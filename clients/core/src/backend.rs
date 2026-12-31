//! The OS seams. Each client implements these for its platform; `fakes`
//! implements them for tests on any OS.

use std::time::Duration;

use crate::plan::PlannedEvent;
use crate::privacy::{AxNode, CapturePlan, ProcessProbe, TargetBinding, WindowInfo};
use crate::protocol::{AxElement, DisplayInfo, Mode};

/// One encoded frame.
#[derive(Debug, Clone)]
pub struct Frame {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// The process the pixels came from: Some(binding) for a Private-mode
    /// frame built only from that process's windows, None for full screen.
    pub owner: Option<TargetBinding>,
    /// How long before the grab these pixels were drawn, when the backend
    /// knows and it matters: a picture made earlier and handed over now can
    /// be from before the last input. None: they show the screen at the grab.
    pub age: Option<Duration>,
}

pub trait Capture {
    /// Re-read the display layout before bounds are used for a frame
    /// (#748). Default: no-op for backends that already read live
    /// coordinates (X11) or cannot change (portal snapshots). The session
    /// calls this at the top of every capture cycle.
    fn refresh(&mut self) {}
    /// Why the screen is not the user's desktop now (the PC is locked, or
    /// Windows asks for permission on a screen of its own): no frame is sent
    /// until it is back, and the reason goes to the brain. Default: never,
    /// for a backend that cannot tell.
    fn screen_away(&self) -> Option<&'static str> {
        None
    }
    fn displays(&self) -> Vec<DisplayInfo>;
    /// `[x, y, w, h]` of a display in global points.
    fn display_bounds(&self, display: u32) -> Option<[f64; 4]>;
    /// Top-level windows with their owning process (for Private mode).
    fn windows(&self) -> Vec<WindowInfo>;
    /// On-screen windows of password managers (`privacy::is_password_manager`),
    /// `[x, y, w, h]` in global points: `grab` blacks them out when the plan
    /// lists them. Default: none, for a backend that cannot list windows
    /// (the Wayland portal hands over finished frames).
    fn password_manager_windows(&self) -> Vec<[f64; 4]> {
        Vec::new()
    }
    /// Private mode: password manager windows when only `target_pid`'s own
    /// windows can cover its vaults. Default: same as `password_manager_windows`.
    fn password_manager_windows_for(&self, _target_pid: Option<u32>) -> Vec<[f64; 4]> {
        self.password_manager_windows()
    }
    /// Capture what `plan` allows: its region, masked to `plan.keep` when set,
    /// with `plan.hide` blacked out (`privacy::black_out`) before encoding.
    /// Windows: Windows.Graphics.Capture (per window in Private mode).
    /// Linux: X11 per-window capture, or the ScreenCast portal on Wayland.
    fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String>;
    /// What the log should say about the last grab, each thing once.
    fn notes(&mut self) -> Vec<String> {
        Vec::new()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum AxAction {
    Press,
    Focus,
    Insert(String),
}

/// Whether an action or a post that failed with `error` may have happened, or
/// happened in part: the app did not answer in time, or took some of the text.
pub fn may_have_worked(error: &str) -> bool {
    (error.starts_with("app_not_responding: ") && !error.contains("nothing was done"))
        || [
            "type_not_delivered: only a part",
            "type_not_delivered: the box took only",
            "type_not_delivered: the target control's text",
        ]
        .iter()
        .any(|part| error.starts_with(part))
}

pub trait Accessibility {
    /// The bound target's accessibility tree, rects in pixels of the frame
    /// that shows `region` at `frame` size. Reads only that process.
    /// Windows: UI Automation. Linux: AT-SPI.
    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String>;
    /// Whether the last `tree` left something out because the app has more
    /// than one read takes. The model is then told the list is not complete.
    fn cut_short(&self) -> bool {
        false
    }
    /// Act on an element without the pointer (invoke, focus, set value).
    /// Returns the `observed.via` value: ax-press, ax-focus, ax-insert, ax-value.
    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String>;
}

/// What a typed text line's read-back told (`observed.verified`, public #3454).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypedCheck {
    /// A fresh read of the target control shows the typed text.
    Verified,
    /// The text went out, but nothing showed that it arrived; the reason is
    /// `observed.unverified` (a short code, never field or typed text).
    Unverified(&'static str),
}

pub trait Input {
    /// `input_backend` in session.create.
    fn name(&self) -> &'static str;
    /// The read-back of the text the last `post` typed: `None` when it typed
    /// none, when the target is a password field (never read), or when this
    /// backend does not read typed text back. Taken once per post.
    fn take_typed_check(&mut self) -> Option<TypedCheck> {
        None
    }
    /// Whether the user said yes to the line `post` sends next, told before
    /// every post. Without it a backend sends no key into what may be a
    /// password field, also one a Return or Tab in the line moved on to, which
    /// the session's own check before the line cannot see.
    fn allow_secure(&mut self, _yes: bool) {}
    /// Post events. Background mode delivers to `target` only (no pointer
    /// takeover); drive mode posts system input. Returns `observed.via`.
    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String>;
    /// Keys and buttons the agent holds down now (`plan::Held::names`). A
    /// backend that posts system input tracks them, leaves them out of its
    /// "user holds a modifier" check, and lets go of them in `release_all`.
    fn held(&self) -> Vec<String> {
        Vec::new()
    }
    /// Let go of everything the agent holds; returns what was released. The
    /// session calls it on Esc twice, user takeover, a failed post, `release
    /// all` and exit. A backend whose post fails part way through also
    /// releases before returning the error.
    fn release_all(&mut self) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    /// Let go as a stop does (Esc twice, takeover, a failed post, exit): a
    /// held mouse button first goes back to where it went down
    /// (`Held::let_go_events`), so the control it was dragged onto does not
    /// fire. Backends that hold a button override it.
    fn let_go(&mut self) -> Result<Vec<String>, String> {
        self.release_all()
    }
    /// Frame `seq` went out in full-screen Drive mode, where pointer input
    /// goes to whatever window is under the point. A backend that checks
    /// pointer lines against their frame (`check_frame`) remembers the
    /// windows and controls on screen now; it may forget frames before
    /// `oldest_kept`, which the session no longer maps.
    fn frame_sent(&mut self, _seq: u32, _oldest_kept: u32) {}
    /// Full-screen Drive mode, before a pointer line planned on frame `seq`
    /// is posted: `Err("stale_target")` when the window or control under one
    /// of its points is not the one that was there when `seq` went out, or
    /// when that is unknown. Nothing is posted then; the brain waits for a
    /// newer frame and plans again. Default: no check.
    /// Full-screen Drive has no bound target whose tree could be read: whether
    /// the control with the keyboard is, or may be, a password field. A backend
    /// that cannot tell says yes.
    fn focus_may_be_password(&mut self) -> bool {
        true
    }

    fn check_frame(&mut self, _seq: u32, _events: &[PlannedEvent]) -> Result<(), String> {
        Ok(())
    }
}

/// Every OS seam a client needs, boxed so the session is OS-neutral.
pub struct Backends {
    pub capture: Box<dyn Capture>,
    pub ax: Box<dyn Accessibility>,
    pub input: Box<dyn Input>,
    pub probe: Box<dyn ProcessProbe>,
}
