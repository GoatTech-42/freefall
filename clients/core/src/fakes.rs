//! Fake OS backends: a fixture frame, a scripted accessibility tree, an input
//! recorder. They run on any OS and never touch the real screen, pointer or
//! keyboard, so the whole client is testable on a Mac.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use crate::backend::{Accessibility, AxAction, Backends, Capture, Frame, Input};
use crate::plan::{Held, PlannedEvent};
use crate::privacy::{AxNode, CapturePlan, ProcessProbe, TargetBinding, WindowInfo};
use crate::protocol::{AxElement, DisplayInfo, Mode};

/// 1280x800 JPEG: white, a blue button-sized block in the middle.
pub const FIXTURE_JPEG: &[u8] = include_bytes!("../fixtures/frame.jpg");
pub const FIXTURE_SIZE: [u32; 2] = [1280, 800];

/// What the input fake posted, in order, with the mode it was posted in.
pub type PostedLog = Rc<RefCell<Vec<(Mode, PlannedEvent)>>>;

pub struct FakeCapture {
    pub display: DisplayInfo,
    pub windows: Rc<RefCell<Vec<WindowInfo>>>,
    /// The owner the next frames report (Private mode). None = full screen.
    pub owner: Option<TargetBinding>,
    pub grabs: Rc<RefCell<u32>>,
    /// Every grab fails with this error while it is set (a device reset).
    pub grab_fail: Rc<RefCell<Option<String>>>,
    /// Why the user's screen is away (`Capture::screen_away`).
    pub away: Rc<RefCell<Option<&'static str>>>,
    /// Windows the fake reports as password managers (global points).
    pub password_managers: Rc<RefCell<Vec<[f64; 4]>>>,
    /// The target pid each password manager read was scoped to.
    pub password_manager_targets: Rc<RefCell<Vec<Option<u32>>>>,
    /// Every plan `grab` was given, in order.
    pub plans: Rc<RefCell<Vec<CapturePlan>>>,
    /// Password manager windows that open while the next grab runs.
    pub opens_during_grab: Rc<RefCell<Vec<[f64; 4]>>>,
    /// What each grab blacked out (`CapturePlan::hidden_after_grab`).
    pub hidden: Rc<RefCell<Vec<Vec<[f64; 4]>>>>,
    /// When true, a frame grabbed after input was posted differs from the
    /// fixture (bytes after the JPEG's end), as a real screen shows typed
    /// text: the brain does not take an action that changed nothing as done.
    pub shows_input: Rc<RefCell<bool>>,
    /// The input fake's log, for `shows_input` (set by `backends`).
    pub posted: Option<PostedLog>,
    /// The age the next frames report (`Frame::age`).
    pub age: Rc<RefCell<Option<Duration>>>,
    /// How many times the window list was read.
    pub window_reads: Rc<RefCell<u32>>,
    /// Where the display is now, when it moved.
    pub moved_to: Rc<RefCell<Option<[f64; 2]>>>,
    /// The display is gone, or goes while the next grab runs.
    pub unplugged: Rc<RefCell<bool>>,
    pub unplugs_during_grab: Rc<RefCell<bool>>,
    /// What the next grab has to say for the log (`Capture::notes`).
    pub notes: Rc<RefCell<Vec<String>>>,
}

impl FakeCapture {
    pub fn new() -> Self {
        FakeCapture {
            display: DisplayInfo {
                id: 1,
                width_pt: 1280.0,
                height_pt: 800.0,
                scale: 1.0,
                origin: [0.0, 0.0],
            },
            windows: Rc::default(),
            owner: None,
            grabs: Rc::new(RefCell::new(0)),
            grab_fail: Rc::default(),
            away: Rc::default(),
            password_managers: Rc::default(),
            password_manager_targets: Rc::default(),
            plans: Rc::default(),
            opens_during_grab: Rc::default(),
            hidden: Rc::default(),
            shows_input: Rc::default(),
            posted: None,
            age: Rc::default(),
            window_reads: Rc::default(),
            moved_to: Rc::default(),
            unplugged: Rc::default(),
            unplugs_during_grab: Rc::default(),
            notes: Rc::default(),
        }
    }
}

impl Default for FakeCapture {
    fn default() -> Self {
        Self::new()
    }
}

impl Capture for FakeCapture {
    fn screen_away(&self) -> Option<&'static str> {
        *self.away.borrow()
    }
    fn displays(&self) -> Vec<DisplayInfo> {
        vec![self.display.clone()]
    }
    fn display_bounds(&self, display: u32) -> Option<[f64; 4]> {
        let [x, y] = self.moved_to.borrow().unwrap_or(self.display.origin);
        (display == self.display.id && !*self.unplugged.borrow()).then_some([
            x,
            y,
            self.display.width_pt,
            self.display.height_pt,
        ])
    }
    fn windows(&self) -> Vec<WindowInfo> {
        *self.window_reads.borrow_mut() += 1;
        self.windows.borrow().clone()
    }
    fn password_manager_windows(&self) -> Vec<[f64; 4]> {
        self.password_managers.borrow().clone()
    }
    fn password_manager_windows_for(&self, target_pid: Option<u32>) -> Vec<[f64; 4]> {
        self.password_manager_targets.borrow_mut().push(target_pid);
        self.password_manager_windows()
    }
    fn notes(&mut self) -> Vec<String> {
        self.notes.take()
    }
    fn grab(&mut self, _display: u32, plan: &CapturePlan) -> Result<Frame, String> {
        *self.grabs.borrow_mut() += 1;
        if self.unplugs_during_grab.take() {
            *self.unplugged.borrow_mut() = true;
            return Err("capture: unknown display".into());
        }
        if let Some(e) = self.grab_fail.borrow().clone() {
            return Err(e);
        }
        self.plans.borrow_mut().push(plan.clone());
        let opened: Vec<[f64; 4]> = self.opens_during_grab.borrow_mut().drain(..).collect();
        self.password_managers.borrow_mut().extend(opened);
        let hidden = plan.hidden_after_grab(|| self.password_manager_windows_for(plan.target_pid));
        self.hidden.borrow_mut().push(hidden);
        // The fixture stands in for whatever the plan allows; Private-mode
        // frames report the owner the test set.
        let owner = if plan.keep.is_some() { self.owner } else { None };
        let mut jpeg = FIXTURE_JPEG.to_vec();
        if *self.shows_input.borrow()
            && let Some(posted) = &self.posted
        {
            let n = posted.borrow().len();
            if n > 0 {
                jpeg.extend_from_slice(&(n as u64).to_le_bytes());
            }
        }
        Ok(Frame {
            jpeg,
            width: FIXTURE_SIZE[0],
            height: FIXTURE_SIZE[1],
            owner,
            age: *self.age.borrow(),
        })
    }
}

#[derive(Default)]
pub struct FakeAccessibility {
    pub tree: Rc<RefCell<Vec<AxNode>>>,
    pub acted: Rc<RefCell<Vec<(String, AxAction)>>>,
    pub reads: Rc<RefCell<Vec<TargetBinding>>>,
    /// Every tree read fails with this error while it is set (a timeout, a
    /// dead AT-SPI bus).
    pub fail: Rc<RefCell<Option<String>>>,
    /// Every `act` call fails with this error while it is set (a read-only
    /// field, no press action, a dead bus).
    pub act_fail: Rc<RefCell<Option<String>>>,
    /// Reads leave something out (`Accessibility::cut_short`).
    pub cut_short: Rc<RefCell<bool>>,
}

impl Accessibility for FakeAccessibility {
    fn tree(&mut self, target: TargetBinding, _region: [f64; 4], _frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
        self.reads.borrow_mut().push(target);
        if let Some(e) = self.fail.borrow().clone() {
            return Err(e);
        }
        Ok(self.tree.borrow().clone())
    }
    fn cut_short(&self) -> bool {
        *self.cut_short.borrow()
    }
    fn act(&mut self, _target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String> {
        if let Some(e) = self.act_fail.borrow().clone() {
            return Err(e);
        }
        let name = element.title.clone().or(element.label.clone()).unwrap_or_default();
        self.acted.borrow_mut().push((name, action.clone()));
        Ok(match action {
            AxAction::Press => "ax-press",
            AxAction::Focus => "ax-focus",
            AxAction::Insert(_) => "ax-insert",
        })
    }
}

/// Records what would be posted and what the agent would hold. `fail_after`
/// makes the next post stop after that many events, like a SendInput call
/// that Windows cuts short; the fake then releases, as a real backend must.
#[derive(Default)]
pub struct FakeInput {
    pub posted: Rc<RefCell<Vec<(Mode, PlannedEvent)>>>,
    pub held: Rc<RefCell<Held>>,
    /// Every release, with what it let go of.
    pub released: Rc<RefCell<Vec<Vec<String>>>>,
    pub fail_after: Rc<RefCell<Option<usize>>>,
    /// Every `Input::allow_secure`, one per post.
    pub allowed_secure: Rc<RefCell<Vec<bool>>>,
    /// Every `frame_sent` call, as (seq, oldest kept).
    pub frames_sent: Rc<RefCell<Vec<(u32, u32)>>>,
    /// Every `check_frame` call, by seq.
    pub frames_checked: Rc<RefCell<Vec<u32>>>,
    /// Frames whose window or control under the point has changed since:
    /// `check_frame` refuses lines planned on them with `stale_target`.
    pub stale_frames: Rc<RefCell<Vec<u32>>>,
    /// The focused control is readable and is not a password field. Unset,
    /// `focus_may_be_password` fails closed like the trait's default.
    pub plain_focus: Rc<RefCell<bool>>,
}

impl Input for FakeInput {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn allow_secure(&mut self, yes: bool) {
        self.allowed_secure.borrow_mut().push(yes);
    }
    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        assert!(
            !mode.posts_nothing(),
            "dry-run and guide must never reach an input backend"
        );
        let cut = self.fail_after.borrow_mut().take();
        for e in events.iter().take(cut.unwrap_or(usize::MAX)) {
            self.posted.borrow_mut().push((mode, e.clone()));
            self.held.borrow_mut().apply(e);
        }
        if cut.is_some_and(|n| n < events.len()) {
            self.release_all()?;
            return Err("input: blocked part way (fake)".into());
        }
        Ok(if mode == Mode::Background && target.is_some() {
            "pid-events"
        } else {
            "hid-events"
        })
    }
    fn held(&self) -> Vec<String> {
        self.held.borrow().names()
    }
    fn release_all(&mut self) -> Result<Vec<String>, String> {
        let ups = self.held.borrow().release_events();
        self.release_with(ups)
    }
    fn let_go(&mut self) -> Result<Vec<String>, String> {
        let ups = self.held.borrow().let_go_events();
        self.release_with(ups)
    }
    fn frame_sent(&mut self, seq: u32, oldest_kept: u32) {
        self.frames_sent.borrow_mut().push((seq, oldest_kept));
    }
    fn focus_may_be_password(&mut self) -> bool {
        !*self.plain_focus.borrow()
    }
    fn check_frame(&mut self, seq: u32, _events: &[PlannedEvent]) -> Result<(), String> {
        self.frames_checked.borrow_mut().push(seq);
        if self.stale_frames.borrow().contains(&seq) {
            return Err("stale_target".into());
        }
        Ok(())
    }
}

impl FakeInput {
    fn release_with(&mut self, ups: Vec<PlannedEvent>) -> Result<Vec<String>, String> {
        let names = self.held.borrow().names();
        let mode = self.posted.borrow().last().map(|(m, _)| *m).unwrap_or(Mode::Drive);
        self.posted.borrow_mut().extend(ups.into_iter().map(|e| (mode, e)));
        self.held.borrow_mut().clear();
        self.released.borrow_mut().push(names.clone());
        Ok(names)
    }
}

#[derive(Default, Clone)]
pub struct FakeProbe {
    pub alive: Rc<RefCell<HashMap<u32, u64>>>,
}

impl ProcessProbe for FakeProbe {
    fn start_time(&self, pid: u32) -> Option<u64> {
        self.alive.borrow().get(&pid).copied()
    }
}

/// Handles to inspect the fakes after they are boxed into `Backends`.
pub struct FakeHandles {
    pub windows: Rc<RefCell<Vec<WindowInfo>>>,
    pub grabs: Rc<RefCell<u32>>,
    pub grab_fail: Rc<RefCell<Option<String>>>,
    pub tree: Rc<RefCell<Vec<AxNode>>>,
    pub acted: Rc<RefCell<Vec<(String, AxAction)>>>,
    pub ax_reads: Rc<RefCell<Vec<TargetBinding>>>,
    pub ax_fail: Rc<RefCell<Option<String>>>,
    pub ax_act_fail: Rc<RefCell<Option<String>>>,
    pub posted: Rc<RefCell<Vec<(Mode, PlannedEvent)>>>,
    pub held: Rc<RefCell<Held>>,
    pub released: Rc<RefCell<Vec<Vec<String>>>>,
    pub fail_after: Rc<RefCell<Option<usize>>>,
    pub frames_sent: Rc<RefCell<Vec<(u32, u32)>>>,
    pub frames_checked: Rc<RefCell<Vec<u32>>>,
    pub stale_frames: Rc<RefCell<Vec<u32>>>,
    pub alive: Rc<RefCell<HashMap<u32, u64>>>,
    pub password_managers: Rc<RefCell<Vec<[f64; 4]>>>,
    pub password_manager_targets: Rc<RefCell<Vec<Option<u32>>>>,
    pub plans: Rc<RefCell<Vec<CapturePlan>>>,
    pub opens_during_grab: Rc<RefCell<Vec<[f64; 4]>>>,
    pub hidden: Rc<RefCell<Vec<Vec<[f64; 4]>>>>,
    pub shows_input: Rc<RefCell<bool>>,
    pub age: Rc<RefCell<Option<Duration>>>,
    pub window_reads: Rc<RefCell<u32>>,
    pub moved_to: Rc<RefCell<Option<[f64; 2]>>>,
    pub notes: Rc<RefCell<Vec<String>>>,
    pub unplugged: Rc<RefCell<bool>>,
    pub unplugs_during_grab: Rc<RefCell<bool>>,
    pub ax_cut_short: Rc<RefCell<bool>>,
    pub allowed_secure: Rc<RefCell<Vec<bool>>>,
    pub plain_focus: Rc<RefCell<bool>>,
}

/// Fake backends. `target` makes the fake capture report frames from that
/// app instance and lists one window for it; it is also alive in the probe.
pub fn backends(target: Option<TargetBinding>) -> (Backends, FakeHandles) {
    let mut capture = FakeCapture::new();
    let probe = FakeProbe::default();
    if let Some(t) = target {
        capture.owner = Some(t);
        capture.windows.borrow_mut().push(WindowInfo {
            owner: t,
            rect: [100.0, 100.0, 800.0, 500.0],
            on_screen: true,
        });
        probe.alive.borrow_mut().insert(t.pid, t.start_time);
    }
    let ax = FakeAccessibility::default();
    let input = FakeInput::default();
    capture.posted = Some(input.posted.clone());
    let handles = FakeHandles {
        windows: capture.windows.clone(),
        grabs: capture.grabs.clone(),
        grab_fail: capture.grab_fail.clone(),
        tree: ax.tree.clone(),
        acted: ax.acted.clone(),
        ax_reads: ax.reads.clone(),
        ax_fail: ax.fail.clone(),
        ax_act_fail: ax.act_fail.clone(),
        posted: input.posted.clone(),
        held: input.held.clone(),
        released: input.released.clone(),
        fail_after: input.fail_after.clone(),
        frames_sent: input.frames_sent.clone(),
        frames_checked: input.frames_checked.clone(),
        stale_frames: input.stale_frames.clone(),
        alive: probe.alive.clone(),
        password_managers: capture.password_managers.clone(),
        password_manager_targets: capture.password_manager_targets.clone(),
        plans: capture.plans.clone(),
        opens_during_grab: capture.opens_during_grab.clone(),
        hidden: capture.hidden.clone(),
        shows_input: capture.shows_input.clone(),
        age: capture.age.clone(),
        window_reads: capture.window_reads.clone(),
        moved_to: capture.moved_to.clone(),
        unplugged: capture.unplugged.clone(),
        notes: capture.notes.clone(),
        unplugs_during_grab: capture.unplugs_during_grab.clone(),
        ax_cut_short: ax.cut_short.clone(),
        allowed_secure: input.allowed_secure.clone(),
        plain_focus: input.plain_focus.clone(),
    };
    (
        Backends {
            capture: Box::new(capture),
            ax: Box::new(ax),
            input: Box::new(input),
            probe: Box::new(probe),
        },
        handles,
    )
}
