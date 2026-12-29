//! Password fields in the picture, pure: which windows are asked for theirs
//! and how often, and which parts of the frame are blacked out for them. The
//! real reads (`win::secrets`) ask UI Automation for `IsPassword` elements,
//! bounds only and never a value, and look for classic edit boxes with
//! `ES_PASSWORD`, which needs no answer from the app.
//!
//! An app may be slow to answer, or not know UI Automation at all, and the
//! pictures must go on: a slow app is asked less often, one that gave no
//! answer is left alone for a while, and what it said last still counts. A
//! window nobody asked yet is black; one that was asked and never gave an
//! answer is sent as it is, and the log says so once.

use std::collections::{HashMap, HashSet};

use crate::winlist::{RawWindow, is_shell_window, owner};
use freefall_client_core::privacy::{intersect, visible_parts};

/// How long a window that gave no answer is not asked again, seconds. The
/// same between two tries to get UI Automation itself.
pub const SILENT_S: f64 = 10.0;
/// A window behind another app's is asked at most this often, seconds.
pub const BEHIND_S: f64 = 1.0;
/// The rest between two reads of a window that is not in front, in lengths of
/// its last read: a slow app has time for its own work.
const REST: f64 = 2.0;
/// An app quicker than this is asked before the grab as well as after it.
const QUICK_S: f64 = 0.05;
/// The deadline of one pass: once it took this long, no other window is
/// asked.
pub const PASS_S: f64 = 0.3;

/// Windows gave no list of the open windows: nobody knows what is in the
/// picture, so none is sent.
pub const NO_LIST: &str = "Windows gave no list of the open windows, so password fields cannot be covered";
/// For the log, once, while UI Automation cannot be used.
pub const NO_CLIENT: &str = "password fields: Windows' UI Automation does not start, so only classic password boxes \
are blacked out. It is tried again every 10 s";

/// For the log, once per app.
pub fn no_answer(program: &str) -> String {
    format!(
        "password fields: {program} does not say where they are, so only classic password boxes are blacked out there"
    )
}

/// Who answers for a window. Tests stand in for UI Automation here.
pub trait Ask {
    /// Seconds on a clock that only goes forward.
    fn now(&self) -> f64;
    /// The bounds of the window's password fields, in global points. None:
    /// no answer (too slow, refused, closed meanwhile).
    fn fields(&mut self, window: &RawWindow) -> Option<Vec<[f64; 4]>>;
    /// The bounds of the element with the keyboard when it is a password
    /// field. None: it is not one, or no answer.
    fn focused(&mut self) -> Option<[f64; 4]>;
}

/// What one window said last.
#[derive(Debug, Clone, Default)]
struct Seen {
    /// Bounds from the window's top left corner, so they move with it.
    rects: Vec<[f64; 4]>,
    /// No new question before this time.
    next: f64,
    /// How long the last answer took. None: the last question got none.
    took: Option<f64>,
}

/// Where a window stands for the pictures.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Place {
    /// The one in front; in Private mode, with another app in front, the
    /// shared app's topmost. Asked whatever the pass took.
    First,
    /// Another window of the shared app.
    Shared,
    Behind,
}

/// What one look found, in global points.
#[derive(Debug, Default, PartialEq)]
pub struct Pass {
    /// The parts of known password fields that show.
    fields: Vec<[f64; 4]>,
    /// The parts that show of windows nobody asked yet.
    unasked: Vec<(isize, [f64; 4])>,
}

impl Pass {
    /// Fields known without asking (classic password boxes).
    pub fn add(&mut self, fields: Vec<[f64; 4]>) {
        self.fields.extend(fields);
    }
}

/// The last answer of every window that was asked.
#[derive(Debug, Default)]
pub struct Fields {
    seen: HashMap<isize, Seen>,
    /// The window that was `Place::First` last.
    first: isize,
    /// No window but the first is asked before this time: several that do
    /// not answer must not take turns holding up every picture.
    others: f64,
    /// Apps the log named already, and those it has to name now.
    said: HashSet<u32>,
    unsaid: Vec<u32>,
}

impl Fields {
    fn due(&self, hwnd: isize, place: Place, after: bool, now: f64, spent: f64) -> bool {
        if place != Place::First && (spent >= PASS_S || now < self.others) {
            return false;
        }
        let Some(seen) = self.seen.get(&hwnd) else {
            return true;
        };
        match (place, seen.took) {
            // A page can scroll while the picture is taken, so the one in
            // front is asked after it, however long it takes, as long as it
            // answers. Before it only when it is quick: the other windows
            // would never get their turn next to a slow one.
            (Place::First, Some(took)) => after || took < QUICK_S,
            (Place::Shared, Some(took)) if after && took < PASS_S => true,
            _ => now >= seen.next,
        }
    }

    /// Ask the windows in the picture that are due, and say what to cover.
    /// `front`: the window with the keyboard. `after`: the picture was just
    /// taken. `ask` None: there is no UI Automation, so no window can be
    /// asked and none is black for it.
    pub fn pass(
        &mut self,
        raws: &[RawWindow],
        target_pid: Option<u32>,
        front: isize,
        after: bool,
        ask: Option<&mut dyn Ask>,
    ) -> Result<Pass, String> {
        if raws.is_empty() {
            return Err(NO_LIST.into());
        }
        let mut shown = windows(raws, target_pid);
        self.seen.retain(|h, _| shown.iter().any(|w| w.hwnd == *h));
        let nobody = ask.is_none();
        if let Some(ask) = ask {
            let first = match target_pid {
                Some(_) if !shown.iter().any(|w| w.hwnd == front) => shown.first().map_or(0, |w| w.hwnd),
                _ => front,
            };
            // The user turned to it, so it may well answer now.
            if first != self.first {
                self.first = first;
                if let Some(seen) = self.seen.get_mut(&first) {
                    seen.next = 0.0;
                }
            }
            // The one in front, then those nobody asked yet: they are black.
            shown.sort_by_key(|w| (w.hwnd != first, self.seen.contains_key(&w.hwnd)));
            let began = ask.now();
            for w in shown.iter().copied() {
                let place = match (w.hwnd == first, target_pid) {
                    (true, _) => Place::First,
                    (_, Some(_)) => Place::Shared,
                    _ => Place::Behind,
                };
                let now = ask.now();
                if self.due(w.hwnd, place, after, now, now - began) {
                    self.ask(w, place, w.hwnd == front, now, ask);
                }
            }
        }
        let rects = |w: &RawWindow| self.of(w.hwnd, w.rect());
        let mut out = Pass {
            fields: covered(raws, target_pid, &rects),
            unasked: Vec::new(),
        };
        if !nobody {
            for w in shown.iter().filter(|w| !self.seen.contains_key(&w.hwnd)) {
                let whole = |o: &RawWindow| if o.hwnd == w.hwnd { vec![w.rect()] } else { vec![] };
                let parts = covered(raws, target_pid, &whole);
                out.unasked.extend(parts.into_iter().map(|r| (w.hwnd, r)));
            }
        }
        Ok(out)
    }

    fn ask(&mut self, w: &RawWindow, place: Place, front: bool, now: f64, ask: &mut dyn Ask) {
        let answer = ask.fields(w).map(|mut rects| {
            // One thing less to know must not lose what the window just said.
            if front && let Some(bounds) = ask.focused() {
                rects.push(focused_field(bounds, w.rect()));
            }
            rects
        });
        let done = ask.now();
        let took = done - now;
        if place != Place::First && took >= PASS_S {
            self.others = done + took * REST;
        }
        let seen = self.seen.entry(w.hwnd).or_default();
        let Some(rects) = answer else {
            // Its last answer stands.
            (seen.next, seen.took) = (done + SILENT_S, None);
            let app = owner(w).0;
            if seen.rects.is_empty() && self.said.insert(app) {
                self.unsaid.push(app);
            }
            return;
        };
        let rest = match place {
            Place::Behind => (took * REST).max(BEHIND_S),
            _ if took < QUICK_S => 0.0,
            _ => took * REST,
        };
        let [x, y, ..] = w.rect();
        *seen = Seen {
            rects: rects.iter().map(|r| [r[0] - x, r[1] - y, r[2], r[3]]).collect(),
            next: done + rest,
            took: Some(took),
        };
    }

    /// The apps to name in the log ([`no_answer`]), each once.
    pub fn unsaid(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.unsaid)
    }

    /// Everything to cover in a picture taken between two passes. A window
    /// the second one asked is no longer black for the first.
    pub fn both(&self, before: Pass, after: Pass) -> Vec<[f64; 4]> {
        let still = |(h, r): (isize, [f64; 4])| (!self.seen.contains_key(&h)).then_some(r);
        let mut out = before.fields;
        out.extend(after.fields);
        out.extend(before.unasked.into_iter().chain(after.unasked).filter_map(still));
        out
    }

    /// The window's fields where it is now, in global points.
    fn of(&self, hwnd: isize, window: [f64; 4]) -> Vec<[f64; 4]> {
        let Some(seen) = self.seen.get(&hwnd) else {
            return Vec::new();
        };
        seen.rects
            .iter()
            .map(|r| [r[0] + window[0], r[1] + window[1], r[2], r[3]])
            .collect()
    }
}

/// The bounds to cover for the password field that has the keyboard: its own,
/// or its whole window when the app does not say where it is.
pub fn focused_field(bounds: [f64; 4], window: [f64; 4]) -> [f64; 4] {
    if bounds[2] > 0.0 && bounds[3] > 0.0 {
        bounds
    } else {
        window
    }
}

/// The windows whose password fields can be in the picture, topmost first.
/// With `target_pid` (Private mode) only that app's own windows are.
pub fn windows(raws: &[RawWindow], target_pid: Option<u32>) -> Vec<&RawWindow> {
    raws.iter()
        .filter(|w| w.on_screen() && !w.excluded_from_capture && !is_shell_window(&w.class))
        .filter(|w| target_pid.is_none_or(|pid| owner(w).0 == pid))
        .collect()
}

/// The parts of the windows' password fields that show: a field loses what
/// the windows in front of its own cover, as a password manager window does
/// (`winlist::password_manager_rects_for`). `fields` gives one window's
/// fields in global points. In Private mode other apps cover nothing: their
/// windows are not in the frame.
pub fn covered(
    raws: &[RawWindow],
    target_pid: Option<u32>,
    fields: &dyn Fn(&RawWindow) -> Vec<[f64; 4]>,
) -> Vec<[f64; 4]> {
    let mut above: Vec<[f64; 4]> = Vec::new();
    let mut out = Vec::new();
    for w in raws {
        if !w.on_screen() || target_pid.is_some_and(|pid| owner(w).0 != pid) {
            continue;
        }
        if !w.excluded_from_capture {
            for f in fields(w) {
                // A field scrolled out of its window is not in the picture.
                if let Some(shown) = intersect(f, w.rect()) {
                    out.extend(visible_parts(shown, &above));
                }
            }
            if !w.see_through {
                above.push(w.rect());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(hwnd: isize, pid: u32, bounds: [i32; 4]) -> RawWindow {
        RawWindow {
            hwnd,
            pid,
            visible: true,
            bounds,
            ..Default::default()
        }
    }

    const WINDOW: [f64; 4] = [100.0, 100.0, 400.0, 300.0];
    const FIELD: [f64; 4] = [150.0, 200.0, 120.0, 20.0];
    const NONE: [[f64; 4]; 0] = [];

    /// Window 1 of app 10, on top, and 2 of app 20 beside it.
    fn two() -> Vec<RawWindow> {
        vec![raw(1, 10, [100, 100, 500, 400]), raw(2, 20, [600, 100, 900, 400])]
    }

    /// What a window answers, and how long it takes.
    type Says = (Option<Vec<[f64; 4]>>, f64);

    /// Stands in for UI Automation: what each window answers, and how long
    /// it takes. A window that is not listed has no password field.
    #[derive(Default)]
    struct Fake {
        at: f64,
        says: HashMap<isize, Says>,
        focused: Option<[f64; 4]>,
        asked: Vec<isize>,
    }

    impl Fake {
        fn says(&mut self, hwnd: isize, answer: Option<Vec<[f64; 4]>>, takes: f64) {
            self.says.insert(hwnd, (answer, takes));
        }
        fn asked(&mut self) -> Vec<isize> {
            std::mem::take(&mut self.asked)
        }
    }

    impl Ask for Fake {
        fn now(&self) -> f64 {
            self.at
        }
        fn fields(&mut self, w: &RawWindow) -> Option<Vec<[f64; 4]>> {
            self.asked.push(w.hwnd);
            let (answer, takes) = self.says.get(&w.hwnd).cloned().unwrap_or((Some(vec![]), 0.01));
            self.at += takes;
            answer
        }
        fn focused(&mut self) -> Option<[f64; 4]> {
            self.focused
        }
    }

    /// One picture of the full screen: a pass before it and one after it.
    fn picture(f: &mut Fields, raws: &[RawWindow], front: isize, ask: &mut Fake) -> Vec<[f64; 4]> {
        let before = f.pass(raws, None, front, false, Some(&mut *ask)).unwrap();
        let after = f.pass(raws, None, front, true, Some(ask)).unwrap();
        f.both(before, after)
    }

    #[test]
    fn a_field_only_ui_automation_knows_is_covered_and_moves_with_its_window() {
        let (mut f, mut ask) = (Fields::default(), Fake::default());
        ask.says(1, Some(vec![FIELD]), 0.01);
        assert_eq!(picture(&mut f, &two(), 1, &mut ask), [FIELD, FIELD]);
        // It gives no answer from now on: its last one moves with the window.
        ask.says(1, None, 0.01);
        ask.at = 5.0;
        picture(&mut f, &two(), 1, &mut ask);
        let moved = [raw(1, 10, [0, 50, 400, 350])];
        assert_eq!(picture(&mut f, &moved, 1, &mut ask)[0], [50.0, 150.0, 120.0, 20.0]);
        // Closed: nothing is left of it.
        assert_eq!(picture(&mut f, &two()[1..], 2, &mut ask), NONE);
    }

    #[test]
    fn a_window_nobody_asked_yet_is_black_until_it_was() {
        let (mut f, mut ask) = (Fields::default(), Fake::default());
        let raws = two();
        // The one in front uses up the time of the first pass.
        ask.says(1, Some(vec![]), 0.4);
        let before = f.pass(&raws, None, 1, false, Some(&mut ask)).unwrap();
        assert_eq!(ask.asked(), [1]);
        assert_eq!(before.unasked, [(2, raws[1].rect())]);
        // Closed before anybody asked: it may be in the picture, so it stays black.
        let after = f.pass(&raws[..1], None, 1, true, Some(&mut ask)).unwrap();
        assert_eq!(f.both(before, after), [raws[1].rect()]);
        // A slow window in front never keeps it black: it is asked before the
        // next picture, and only its field is covered then.
        let (mut f, mut ask) = (Fields::default(), Fake::default());
        ask.says(1, Some(vec![]), 0.4);
        let field = [650.0, 200.0, 50.0, 20.0];
        ask.says(2, Some(vec![field]), 0.01);
        assert_eq!(picture(&mut f, &raws, 1, &mut ask), [raws[1].rect(); 2]);
        for _ in 0..3 {
            ask.at += 2.0;
            assert_eq!(picture(&mut f, &raws, 1, &mut ask), [field, field]);
        }
        // The taskbar is never asked, and never black.
        let bar = RawWindow {
            class: "Shell_TrayWnd".into(),
            ..raw(3, 30, [0, 900, 900, 940])
        };
        assert_eq!(picture(&mut f, &[bar], 0, &mut ask), NONE);
    }

    #[test]
    fn a_window_that_never_answered_is_sent_as_it_is_and_the_log_says_so_once() {
        let (mut f, mut ask) = (Fields::default(), Fake::default());
        let mut raws = two();
        raws.push(raw(3, 20, [600, 500, 900, 700])); // the same app again
        for w in [2, 3] {
            ask.says(w, None, 0.01);
        }
        assert_eq!(picture(&mut f, &raws, 1, &mut ask), NONE);
        assert_eq!(f.unsaid(), [20]);
        ask.at = 60.0;
        picture(&mut f, &raws, 1, &mut ask);
        assert!(f.unsaid().is_empty());
        // One whose fields are known keeps them, and the log has nothing to say.
        ask.says(1, Some(vec![FIELD]), 0.01);
        picture(&mut f, &raws, 1, &mut ask);
        ask.says(1, None, 2.0);
        assert_eq!(picture(&mut f, &raws, 1, &mut ask)[0], FIELD);
        assert!(f.unsaid().is_empty());
        assert!(no_answer("notepad").contains("notepad"));
    }

    #[test]
    fn without_ui_automation_nothing_is_black_and_without_a_window_list_nothing_is_sent() {
        let (mut f, mut ask) = (Fields::default(), Fake::default());
        assert_eq!(f.pass(&two(), None, 1, false, None), Ok(Pass::default()));
        // It is there later: the windows are asked then.
        picture(&mut f, &two(), 1, &mut ask);
        assert_eq!(ask.asked()[..2], [1, 2]);
        assert_eq!(f.pass(&[], None, 1, false, Some(&mut ask)), Err(NO_LIST.into()));
    }

    #[test]
    fn a_failed_question_about_the_keyboard_keeps_the_fields_already_found() {
        let (mut f, mut ask) = (Fields::default(), Fake::default());
        ask.says(1, Some(vec![FIELD]), 0.01);
        ask.focused = None; // no answer, or not a password field
        assert_eq!(picture(&mut f, &two(), 1, &mut ask), [FIELD, FIELD]);
        // With one it is covered too, but only for the window in front.
        ask.focused = Some([0.0; 4]);
        assert_eq!(picture(&mut f, &two(), 1, &mut ask)[..2], [FIELD, WINDOW]);
        assert_eq!(f.of(2, two()[1].rect()), NONE);
    }

    #[test]
    fn the_window_in_front_is_asked_after_every_picture_however_slow_it_is() {
        let (mut f, mut ask) = (Fields::default(), Fake::default());
        let raws = two();
        let front = |f: &mut Fields, ask: &mut Fake| {
            picture(f, &raws, 1, ask);
            ask.asked().iter().filter(|h| **h == 1).count()
        };
        assert_eq!(front(&mut f, &mut ask), 2, "quick: before and after");
        ask.says(1, Some(vec![FIELD]), 0.1);
        front(&mut f, &mut ask);
        for _ in 0..3 {
            assert_eq!(front(&mut f, &mut ask), 1, "slower: after it only");
        }
        // It scrolled meanwhile: the old place and the new one are covered.
        let scrolled = [150.0, 150.0, 120.0, 20.0];
        ask.says(1, Some(vec![scrolled]), 0.1);
        assert_eq!(picture(&mut f, &raws, 1, &mut ask), [FIELD, scrolled]);
        ask.asked();
        ask.says(1, Some(vec![FIELD]), 0.5);
        for _ in 0..3 {
            assert_eq!(front(&mut f, &mut ask), 1);
        }
        // Only one that does not answer at all is left alone.
        ask.says(1, None, 2.0);
        front(&mut f, &mut ask);
        assert_eq!(front(&mut f, &mut ask), 0);
        ask.at += SILENT_S;
        assert_eq!(front(&mut f, &mut ask), 1);
    }

    #[test]
    fn a_window_that_comes_to_the_front_is_asked_at_once() {
        let (mut f, mut ask) = (Fields::default(), Fake::default());
        let raws = two();
        picture(&mut f, &raws, 1, &mut ask);
        ask.asked();
        ask.at += 0.5;
        f.pass(&raws, None, 1, false, Some(&mut ask)).unwrap();
        assert_eq!(ask.asked(), [1], "behind: at most once a second");
        f.pass(&raws, None, 2, false, Some(&mut ask)).unwrap();
        assert_eq!(ask.asked()[0], 2, "it waited until then");
        // One that gave no answer behind is tried again when the user turns to it.
        ask.says(1, None, 0.01);
        ask.at += 2.0;
        f.pass(&raws, None, 2, false, Some(&mut ask)).unwrap();
        ask.asked();
        ask.at += 1.0;
        f.pass(&raws, None, 1, false, Some(&mut ask)).unwrap();
        assert_eq!(ask.asked()[0], 1);
    }

    #[test]
    fn windows_that_do_not_answer_never_hold_up_every_picture() {
        // Private mode, an app that hangs with five windows open.
        let raws: Vec<RawWindow> = (1..=5).map(|h| raw(h, 10, [0, 0, 100, 100])).collect();
        let (mut f, mut ask) = (Fields::default(), Fake::default());
        for h in 1..=5 {
            ask.says(h, None, 2.0);
        }
        let mut spent = 0.0;
        for _ in 0..600 {
            let began = ask.at;
            f.pass(&raws, Some(10), 1, false, Some(&mut ask)).unwrap();
            assert!(
                ask.at - began < 2.1 && ask.asked().len() <= 1,
                "one deadline for the pass"
            );
            spent += ask.at - began;
            ask.at += 0.1;
        }
        assert!(spent < ask.at * 0.6, "{spent} of {}", ask.at);
        assert_eq!(f.seen.len(), 5, "each was asked in the end");
        // Refused at once is left alone as well.
        let (mut f, mut ask) = (Fields::default(), Fake::default());
        ask.says(1, None, 0.001);
        for _ in 0..5 {
            f.pass(&raws[..1], Some(10), 1, true, Some(&mut ask)).unwrap();
        }
        assert_eq!(ask.asked(), [1]);
        ask.at += SILENT_S;
        f.pass(&raws[..1], Some(10), 1, true, Some(&mut ask)).unwrap();
        assert_eq!(ask.asked(), [1]);
    }

    #[test]
    fn a_window_whose_capture_setting_cannot_be_read_is_still_covered() {
        // Its fields may be in the picture, and it may hide nothing behind it.
        let (see_through, excluded_from_capture) = crate::winlist::capture_flags(false, None);
        let mut raws = vec![
            RawWindow {
                see_through,
                excluded_from_capture,
                ..raw(1, 10, [100, 100, 500, 400])
            },
            raw(2, 20, [100, 100, 500, 400]),
        ];
        let (mut f, mut ask) = (Fields::default(), Fake::default());
        ask.says(1, Some(vec![FIELD]), 0.01);
        assert_eq!(picture(&mut f, &raws, 1, &mut ask), [FIELD, FIELD]);
        ask.says(1, Some(vec![]), 0.01);
        ask.says(2, Some(vec![FIELD]), 0.01);
        raws.remove(0);
        picture(&mut f, &raws, 2, &mut ask);
        raws.insert(
            0,
            RawWindow {
                see_through,
                excluded_from_capture,
                ..raw(1, 10, [100, 100, 500, 400])
            },
        );
        assert_eq!(picture(&mut f, &raws, 1, &mut ask), [FIELD, FIELD]);
        assert_eq!(crate::winlist::capture_flags(false, Some(0x11)), (false, true));
        assert_eq!(crate::winlist::capture_flags(false, Some(0)), (false, false));
        assert_eq!(crate::winlist::capture_flags(true, Some(0)), (true, false));
    }

    #[test]
    fn a_focused_field_without_bounds_covers_its_window() {
        assert_eq!(focused_field(FIELD, WINDOW), FIELD);
        assert_eq!(focused_field([0.0; 4], WINDOW), WINDOW);
    }

    #[test]
    fn only_the_part_of_a_field_that_shows_is_covered() {
        // Topmost first: another app's window over the right half of the field.
        let raws = [raw(1, 10, [200, 0, 900, 900]), raw(2, 20, [100, 100, 500, 400])];
        let fields = |w: &RawWindow| if w.pid == 20 { vec![FIELD] } else { vec![] };
        assert_eq!(covered(&raws, None, &fields), [[150.0, 200.0, 50.0, 20.0]]);
        // Private mode: that window is not in the frame, so it covers nothing.
        assert_eq!(covered(&raws, Some(20), &fields), [FIELD]);
        assert!(covered(&raws, Some(10), &fields).is_empty());
        // A see-through window, or one left out of capture, covers nothing.
        for clear in [
            RawWindow {
                see_through: true,
                ..raws[0].clone()
            },
            RawWindow {
                excluded_from_capture: true,
                ..raws[0].clone()
            },
        ] {
            assert_eq!(covered(&[clear, raws[1].clone()], None, &fields), [FIELD]);
        }
        // Scrolled out of its window: not in the picture.
        let gone = |_: &RawWindow| vec![[150.0, 500.0, 120.0, 20.0]];
        assert!(covered(&raws[1..], None, &gone).is_empty());
    }

    #[test]
    fn only_windows_in_the_picture_are_asked() {
        let taskbar = RawWindow {
            class: "Shell_TrayWnd".into(),
            ..raw(3, 30, [0, 0, 9, 9])
        };
        let away = RawWindow {
            iconic: true,
            ..raw(4, 20, [0, 0, 9, 9])
        };
        let raws = [raw(1, 10, [0, 0, 9, 9]), taskbar, away, raw(2, 20, [0, 0, 9, 9])];
        let asked = |t| windows(&raws, t).iter().map(|w| w.hwnd).collect::<Vec<_>>();
        assert_eq!(asked(None), [1, 2]);
        assert_eq!(asked(Some(20)), [2]);
    }
}
