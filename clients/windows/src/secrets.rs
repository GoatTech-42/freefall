//! Password fields in the picture, pure: which windows are asked for theirs
//! and how often, and which parts of the frame are blacked out for them. The
//! real reads (`win::secrets`) ask UI Automation for `IsPassword` elements,
//! bounds only and never a value, and look for classic edit boxes with
//! `ES_PASSWORD`, which needs no answer from the app.
//!
//! An app may be slow to answer, or not know UI Automation at all, and the
//! pictures must go on: a slow app is asked less often, one that let the time
//! limit pass is left alone for a while, and what it said last still counts.

use std::collections::HashMap;

use crate::winlist::{RawWindow, is_shell_window, owner};
use freefall_client_core::privacy::{intersect, visible_parts};

/// How long an app that did not answer in time is not asked again, seconds.
pub const SILENT_S: f64 = 10.0;
/// A window that is not in front is asked at most this often, seconds.
pub const BEHIND_S: f64 = 1.0;
/// The rest of the time between two reads of one window, in lengths of its
/// last read: a slow app spends at most a third of the time answering.
const REST: f64 = 2.0;
/// Windows behind the front one get no new read once a pass took this long.
pub const PASS_S: f64 = 0.3;

/// What one window said last.
#[derive(Debug, Clone, Default)]
struct Seen {
    /// Bounds from the window's top left corner, so they move with it.
    rects: Vec<[f64; 4]>,
    /// No new question before this time.
    next: f64,
}

/// The last answer of every window.
#[derive(Debug, Default)]
pub struct Fields(HashMap<isize, Seen>);

impl Fields {
    /// Ask this window now? `spent` is how long this pass already took.
    pub fn due(&self, hwnd: isize, front: bool, now: f64, spent: f64) -> bool {
        (front || spent < PASS_S) && self.0.get(&hwnd).is_none_or(|s| now >= s.next)
    }

    /// The window answered: the bounds of its password fields, in global
    /// points, after `took` seconds.
    pub fn answered(&mut self, hwnd: isize, front: bool, window: [f64; 4], rects: &[[f64; 4]], now: f64, took: f64) {
        let rest = if front {
            took * REST
        } else {
            (took * REST).max(BEHIND_S)
        };
        // A quick app in front is asked for every picture, before and after it.
        let rest = if front && took < 0.05 { 0.0 } else { rest };
        let rects = rects
            .iter()
            .map(|r| [r[0] - window[0], r[1] - window[1], r[2], r[3]])
            .collect();
        self.0.insert(
            hwnd,
            Seen {
                rects,
                next: now + rest,
            },
        );
    }

    /// The window let the time limit pass: its last answer stands.
    pub fn silent(&mut self, hwnd: isize, now: f64) {
        self.0.entry(hwnd).or_default().next = now + SILENT_S;
    }

    /// Forget windows that are gone.
    pub fn keep(&mut self, live: &[isize]) {
        self.0.retain(|h, _| live.contains(h));
    }

    /// The window's fields where it is now, in global points.
    pub fn of(&self, hwnd: isize, window: [f64; 4]) -> Vec<[f64; 4]> {
        let Some(seen) = self.0.get(&hwnd) else {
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

    #[test]
    fn a_field_moves_with_its_window() {
        let mut f = Fields::default();
        f.answered(1, true, WINDOW, &[FIELD], 0.0, 0.01);
        assert_eq!(f.of(1, WINDOW), [FIELD]);
        assert_eq!(f.of(1, [0.0, 50.0, 400.0, 300.0]), [[50.0, 150.0, 120.0, 20.0]]);
        assert!(f.of(2, WINDOW).is_empty());
        f.keep(&[2]);
        assert!(f.of(1, WINDOW).is_empty(), "the window is gone");
    }

    #[test]
    fn a_quick_window_in_front_is_asked_for_every_picture() {
        let mut f = Fields::default();
        assert!(f.due(1, true, 0.0, 9.0), "never asked: now, however long the pass took");
        f.answered(1, true, WINDOW, &[], 0.0, 0.01);
        assert!(f.due(1, true, 0.0, 0.0));
        // One behind it waits, and not at all once the pass is long.
        f.answered(2, false, WINDOW, &[], 0.0, 0.01);
        assert!(!f.due(2, false, 0.5, 0.0));
        assert!(f.due(2, false, 1.0, 0.0));
        assert!(!f.due(2, false, 1.0, PASS_S));
    }

    #[test]
    fn an_app_that_does_not_answer_is_left_alone_and_its_last_answer_stands() {
        let mut f = Fields::default();
        f.answered(1, true, WINDOW, &[FIELD], 0.0, 0.01);
        f.silent(1, 2.0);
        assert!(!f.due(1, true, 2.0, 0.0), "the picture does not wait twice");
        assert!(!f.due(1, true, 11.9, 0.0));
        assert!(f.due(1, true, 12.0, 0.0));
        assert_eq!(f.of(1, WINDOW), [FIELD]);
        // A slow one gets rests twice as long as its reads.
        f.answered(1, true, WINDOW, &[FIELD], 20.0, 0.4);
        assert!(!f.due(1, true, 20.7, 0.0) && f.due(1, true, 20.8, 0.0));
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
