//! Windows that run as administrator, pure. Windows lets a program send
//! neither input nor window messages to a window whose program ranks higher
//! (its integrity level), and drops them without an error. The same rule
//! keeps the keys pressed there from this client's hooks, so while such a
//! window has the keyboard, Esc twice cannot stop anything: nothing is done
//! until another window has it. Letting go of keys is never held back.
//!
//! The levels are read in `win::probe` (`level`). Never escalated around.

use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::protocol::Mode;
use freefall_client_core::safety::{UserEvent, UserEventKind};

/// Another program's integrity level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// The number Windows ranks by: 0x2000 for an ordinary program, 0x3000
    /// for one that runs as administrator.
    Rid(u32),
    /// Windows does not say. It hides that of programs that rank higher.
    Hidden,
    /// The program has exited.
    Gone,
}

/// Windows keeps our input from that program. What cannot be read counts.
pub fn outranks(ours: Option<u32>, theirs: Level) -> bool {
    match (ours, theirs) {
        (_, Level::Gone) => false,
        (Some(ours), Level::Rid(theirs)) => theirs > ours,
        _ => true,
    }
}

/// The shared app, or the window under the pointer, runs as administrator.
pub const THERE: &str = "elevated_target: that window runs as administrator, or Windows does not say whether it \
does, and Freefall does not, so Windows may drop its clicks and keys there. Nothing was done. Ask the user with say to do this step, or to start that app \
again without administrator rights";
/// Another window that runs as administrator has the keyboard.
pub const IN_FRONT: &str = "elevated_target: the window in front runs as administrator, or Windows does not say \
whether it does. Esc twice may not stop Freefall from there, so nothing was done. Ask the user with say to click another window, then try again";

/// May this line run? `there`: the shared app outranks this client. `front`:
/// the window with the keyboard does.
pub fn check(there: bool, front: bool) -> Result<(), String> {
    if there {
        return Err(THERE.into());
    }
    if front {
        return Err(IN_FRONT.into());
    }
    Ok(())
}

/// Drive without a shared app: no press or scroll over a window that outranks
/// us, which Windows would drop without a word. `cursor` is where the pointer
/// is now.
pub fn check_points(
    events: &[PlannedEvent],
    cursor: (f64, f64),
    outranked: &dyn Fn(f64, f64) -> bool,
) -> Result<(), String> {
    let mut at = cursor;
    for e in events {
        match e {
            PlannedEvent::MouseMove { x, y } => at = (*x, *y),
            PlannedEvent::MouseDown { .. } | PlannedEvent::Scroll { .. } if outranked(at.0, at.1) => {
                return Err(THERE.into());
            }
            _ => {}
        }
    }
    Ok(())
}

/// Before the first frame, for a shared app that runs as administrator: a run
/// that could do nothing there does not start; one that only looks says so.
pub fn before_the_run(name: &str, mode: Mode) -> Result<String, String> {
    match mode {
        Mode::Background | Mode::Drive => Err(format!(
            "elevated_target: {name} runs as administrator, or Windows does not say whether it does, and Freefall \
             does not, so Windows may drop its clicks and keys there. Close {name}, start it without \"Run as administrator\", then try again"
        )),
        Mode::DryRun | Mode::Guide => Ok(format!(
            "{name} runs as administrator, or Windows does not say whether it does: Freefall can show it to the \
             model, but Windows may not let Freefall click or type in it"
        )),
    }
}

/// The moment the hooks go deaf, told as the user taking over: what runs in
/// Drive stops and held keys are let go. Once, not on every look.
#[derive(Debug, Default)]
pub struct Deaf(bool);

impl Deaf {
    pub fn look(&mut self, deaf: bool, t: f64) -> Option<UserEvent> {
        let began = deaf && !self.0;
        self.0 = deaf;
        began.then_some(UserEvent {
            kind: UserEventKind::MouseDown,
            tag: 0,
            t,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use freefall_client_core::safety::{Decision, InputArbiter};

    const ORDINARY: u32 = 0x2000;
    const ADMIN: u32 = 0x3000;

    #[test]
    fn only_a_program_that_ranks_higher_is_out_of_reach() {
        assert!(outranks(Some(ORDINARY), Level::Rid(ADMIN)));
        assert!(!outranks(Some(ORDINARY), Level::Rid(ORDINARY)));
        assert!(
            !outranks(Some(ADMIN), Level::Rid(ADMIN)),
            "Freefall runs as administrator too"
        );
        assert!(!outranks(Some(ORDINARY), Level::Rid(0x1000)), "a sandboxed one");
        assert!(outranks(Some(ORDINARY), Level::Hidden), "unknown: the safe side");
        assert!(outranks(None, Level::Rid(ORDINARY)));
        assert!(!outranks(Some(ORDINARY), Level::Gone));
    }

    #[test]
    fn a_line_is_refused_there_and_while_esc_twice_goes_unheard() {
        assert_eq!(check(false, false), Ok(()));
        for (there, front, says) in [
            (true, false, "start that app"),
            (true, true, "start that app"),
            (false, true, "Esc twice"),
        ] {
            let e = check(there, front).unwrap_err();
            assert!(e.starts_with("elevated_target: ") && e.contains(says), "{e}");
            // What cannot be read is refused as well, and is not called more.
            assert!(e.contains("or Windows does not say"), "{e}");
        }
    }

    #[test]
    fn a_press_over_an_elevated_window_is_refused_and_letting_go_is_not() {
        let up = |x: f64, _: f64| x > 100.0;
        let to = |x| PlannedEvent::MouseMove { x, y: 0.0 };
        let scroll = PlannedEvent::Scroll { dx: 0, dy: 3 };
        assert_eq!(check_points(&[to(200.0)], (0.0, 0.0), &up), Ok(()), "only passing over");
        assert_eq!(
            check_points(&[to(200.0), to(50.0), scroll.clone()], (0.0, 0.0), &up),
            Ok(())
        );
        assert!(
            check_points(std::slice::from_ref(&scroll), (200.0, 0.0), &up).is_err(),
            "the pointer is there already"
        );
        assert!(check_points(&[to(200.0), scroll], (0.0, 0.0), &up).is_err());
    }

    #[test]
    fn a_run_that_can_do_nothing_does_not_start() {
        for mode in [Mode::Background, Mode::Drive] {
            let e = before_the_run("regedit", mode).unwrap_err();
            assert!(
                e.starts_with("elevated_target: regedit runs as administrator, or Windows does not say"),
                "{e}"
            );
        }
        for mode in [Mode::DryRun, Mode::Guide] {
            assert!(
                before_the_run("regedit", mode)
                    .unwrap()
                    .contains("runs as administrator, or Windows does not say")
            );
        }
    }

    #[test]
    fn going_deaf_interrupts_the_line_once() {
        let mut deaf = Deaf::default();
        assert_eq!(deaf.look(false, 1.0), None);
        let e = deaf.look(true, 2.0).unwrap();
        assert_eq!(InputArbiter::new().observe(e, true), Decision::Interrupt);
        assert_eq!(deaf.look(true, 3.0), None);
        assert_eq!(deaf.look(false, 4.0), None);
        assert!(deaf.look(true, 5.0).is_some(), "the next time too");
    }
}
