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
use crate::names;
use crate::secrets::{self, Fields, Pass};
use crate::winlist::{self, RawWindow};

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

/// UI Automation's answers on the clock of [`Secrets`].
struct Asker<'a> {
    client: &'a Client,
    clock: Instant,
}

impl secrets::Ask for Asker<'_> {
    fn now(&self) -> f64 {
        self.clock.elapsed().as_secs_f64()
    }
    fn fields(&mut self, w: &RawWindow) -> Option<Vec<[f64; 4]>> {
        self.client.fields(winlist::owner(w).1).ok()
    }
    fn focused(&mut self) -> Option<[f64; 4]> {
        self.client.focused().ok().flatten()
    }
}

/// The password fields UI Automation alone finds in a window, for the
/// end-to-end tests: the picture is black for a classic box either way.
#[doc(hidden)]
pub fn told_by_uia(top: isize) -> Option<Vec<[f64; 4]>> {
    Client::new()?.fields(top).ok()
}

pub struct Secrets {
    client: Option<Client>,
    /// When to try again to get one.
    retry: f64,
    fields: Fields,
    clock: Instant,
    notes: Vec<String>,
    said: bool,
}

impl Secrets {
    pub fn new() -> Secrets {
        Secrets {
            client: None,
            retry: 0.0,
            fields: Fields::default(),
            clock: Instant::now(),
            notes: Vec::new(),
            said: false,
        }
    }

    /// Where password fields show now, `after` a grab or before it. With
    /// `target_pid` (Private mode) only that app's windows are asked. One
    /// window that does not answer takes UI Automation's time limit, and
    /// then no other is asked in the same pass (`crate::secrets`).
    pub fn read(&mut self, target_pid: Option<u32>, after: bool) -> Result<Pass, String> {
        let raws = probe::raw_windows();
        // SAFETY: plain queries; null when nothing is in front.
        let front = unsafe { GetAncestor(GetForegroundWindow(), GA_ROOT) }.0 as isize;
        let now = self.clock.elapsed().as_secs_f64();
        if self.client.is_none() && now >= self.retry {
            self.client = Client::new();
            self.retry = now + secrets::SILENT_S;
            if self.client.is_none() && !self.said {
                self.said = true;
                self.notes.push(secrets::NO_CLIENT.into());
            }
        }
        let mut asker = self.client.as_ref().map(|client| Asker {
            client,
            clock: self.clock,
        });
        let ask = asker.as_mut().map(|a| a as &mut dyn secrets::Ask);
        let mut pass = self.fields.pass(&raws, target_pid, front, after, ask)?;
        for pid in self.fields.unsaid() {
            let image = probe::image_path(pid);
            let program = image.as_deref().map_or("an app", names::program);
            self.notes.push(secrets::no_answer(program));
        }
        pass.add(secrets::covered(&raws, target_pid, &|w| password_boxes(w.hwnd)));
        Ok(pass)
    }

    /// Everything to cover in a picture taken between two reads.
    pub fn both(&self, before: Pass, after: Pass) -> Vec<[f64; 4]> {
        self.fields.both(before, after)
    }

    /// What the log should say, once.
    pub fn notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }
}

impl Default for Secrets {
    fn default() -> Self {
        Self::new()
    }
}
