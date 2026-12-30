//! Whose screen it is, pure. Windows has the user answer a permission prompt
//! (User Account Control) and unlock the PC on a desktop of its own: what is
//! captured meanwhile is not what the user sees, no input arrives, and Esc
//! twice is not heard. No frame is sent then and nothing is done; the task
//! goes on when the user's desktop is back. The reads are in `win::desk`.

/// The brain waits longer for this one (`loop.py`, WINDOWS_PROMPT_HOLD): the
/// user has to read it first.
pub const PROMPT: &str = "a Windows permission prompt is open, and only the user can answer it";
pub const LOCKED: &str = "the PC is locked";
pub const SCREEN_SAVER: &str = "the screen saver is on";

/// Why the screen is not the user's desktop now, None when it is. `locked`:
/// what Windows says of the session, None when it does not say. `ours`: the
/// desktop this program is on. `front`: the one that gets the input, None
/// when Windows does not let this program open it, as with its own.
pub fn away(locked: Option<bool>, ours: &str, front: Option<&str>) -> Option<&'static str> {
    if locked == Some(true) {
        return Some(LOCKED);
    }
    match front {
        Some(name) if name.eq_ignore_ascii_case(ours) => None,
        Some(name) if name.eq_ignore_ascii_case("Screen-saver") => Some(SCREEN_SAVER),
        _ => Some(PROMPT),
    }
}

/// The refusal of a line that comes meanwhile.
pub fn refusal(why: &str) -> String {
    format!("nothing was done: {why}. Wait until the user's screen is back, then look at the new picture")
}

/// May a line in Drive open an app, a page or a folder? Asked first, as for
/// every other line: the user has to see it open and be able to stop it.
/// `front`: the window with the keyboard outranks this client.
pub fn may_open(away: Option<&str>, front: bool) -> Result<(), String> {
    away.map_or(Ok(()), |why| Err(refusal(why)))?;
    crate::elevated::check(false, front)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_users_own_desktop_is_shared() {
        assert_eq!(away(Some(false), "Default", Some("Default")), None);
        assert_eq!(
            away(None, "Default", Some("default")),
            None,
            "an unknown lock state alone"
        );
        assert_eq!(away(Some(false), "Default", None), Some(PROMPT));
        assert_eq!(away(Some(false), "Default", Some("Winlogon")), Some(PROMPT));
        assert_eq!(away(Some(false), "Default", Some("Screen-saver")), Some(SCREEN_SAVER));
        // Locked shows the same desktop as a prompt: the session tells them apart.
        assert_eq!(away(Some(true), "Default", None), Some(LOCKED));
        assert_eq!(away(Some(true), "Default", Some("Default")), Some(LOCKED));
    }

    #[test]
    fn nothing_opens_on_a_locked_pc_or_where_esc_twice_goes_unheard() {
        assert_eq!(may_open(None, false), Ok(()));
        for why in [PROMPT, LOCKED, SCREEN_SAVER] {
            assert_eq!(may_open(Some(why), false), Err(refusal(why)));
        }
        assert!(may_open(None, true).unwrap_err().starts_with("elevated_target: "));
    }

    #[test]
    fn a_line_that_comes_meanwhile_says_why_it_did_nothing() {
        for why in [PROMPT, LOCKED, SCREEN_SAVER] {
            assert!(refusal(why).starts_with(&format!("nothing was done: {why}.")));
            assert!(why.len() <= 200, "the brain takes no longer reason");
        }
    }
}
