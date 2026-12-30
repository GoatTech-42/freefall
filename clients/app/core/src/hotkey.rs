//! The talk shortcut: parsing, display, conflicts, and whether this session
//! can register a global one at all. Registration itself is in the shell
//! (Tauri's global-shortcut plugin); this part is pure and tested.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortcut {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
    /// The one non-modifier key, lower case: `a`, `7`, `space`, `f5`.
    pub key: String,
}

const NAMED_KEYS: &[&str] = &[
    "space",
    "enter",
    "tab",
    "backspace",
    "up",
    "down",
    "left",
    "right",
    "home",
    "end",
    "pageup",
    "pagedown",
    "insert",
    "delete",
    "comma",
    "period",
    "slash",
    "semicolon",
    "quote",
    "minus",
    "equal",
];

/// Combinations that would break the desktop or common editing.
const RESERVED: &[&str] = &[
    "ctrl+c",
    "ctrl+v",
    "ctrl+x",
    "ctrl+z",
    "ctrl+a",
    "ctrl+s",
    "ctrl+w",
    "ctrl+q",
    "alt+f4",
    "alt+tab",
    "ctrl+alt+delete",
    "ctrl+shift+escape",
    "meta+l",
    "meta+d",
];

impl Shortcut {
    /// "ctrl+space", "Ctrl+Shift+Space", "cmd+k" (cmd is meta). Needs at least
    /// one modifier and exactly one key.
    pub fn parse(text: &str) -> Option<Shortcut> {
        let mut s = Shortcut {
            ctrl: false,
            alt: false,
            shift: false,
            meta: false,
            key: String::new(),
        };
        for part in text.split('+').map(|p| p.trim().to_ascii_lowercase()) {
            match part.as_str() {
                "ctrl" | "control" => s.ctrl = true,
                "alt" | "option" => s.alt = true,
                "shift" => s.shift = true,
                "meta" | "super" | "cmd" | "win" => s.meta = true,
                k if s.key.is_empty() && valid_key(k) => s.key = k.to_string(),
                _ => return None,
            }
        }
        (!s.key.is_empty() && (s.ctrl || s.alt || s.shift || s.meta)).then_some(s)
    }

    /// The canonical text stored in settings.
    pub fn text(&self) -> String {
        let mut parts = Vec::new();
        for (on, name) in [
            (self.ctrl, "ctrl"),
            (self.alt, "alt"),
            (self.shift, "shift"),
            (self.meta, "meta"),
        ] {
            if on {
                parts.push(name.to_string());
            }
        }
        parts.push(self.key.clone());
        parts.join("+")
    }

    /// The form the global-shortcut plugin parses: `Ctrl+Shift+Space`.
    pub fn accelerator(&self) -> String {
        let cap = |k: &str| {
            let mut c = k.chars();
            c.next()
                .map(|f| f.to_ascii_uppercase().to_string() + c.as_str())
                .unwrap_or_default()
        };
        let mut parts = Vec::new();
        for (on, name) in [
            (self.ctrl, "Ctrl"),
            (self.alt, "Alt"),
            (self.shift, "Shift"),
            (self.meta, "Super"),
        ] {
            if on {
                parts.push(name.to_string());
            }
        }
        parts.push(match self.key.as_str() {
            k if k.len() == 1 && k.chars().all(|c| c.is_ascii_digit()) => k.to_string(),
            k if k.len() == 1 => k.to_ascii_uppercase(),
            k => cap(k),
        });
        parts.join("+")
    }

    /// Why this shortcut should not be used, if it should not.
    pub fn conflict(&self) -> Option<&'static str> {
        let me = self.text();
        // `text` orders modifiers ctrl, alt, shift, meta; the reserved list uses the same order.
        // Shift alone is how a capital or a sign is typed.
        let typed = self.shift && !(self.ctrl || self.alt || self.meta) && !function_key(&self.key);
        (typed || RESERVED.contains(&me.as_str()))
            .then_some("This shortcut is used by the system or by common editing.")
    }
}

fn valid_key(k: &str) -> bool {
    NAMED_KEYS.contains(&k)
        || (k.len() == 1 && k.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()))
        || function_key(k)
}

fn function_key(k: &str) -> bool {
    k.strip_prefix('f')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=12).contains(&n))
}

/// The default talk shortcut: Ctrl+Space, or Ctrl+Shift+Space when the
/// keyboard has several layouts (Ctrl+Space often switches the input source).
pub fn default_talk(layouts: usize) -> &'static str {
    if layouts > 1 { "ctrl+shift+space" } else { "ctrl+space" }
}

/// Number of keyboard layouts from `setxkbmap -query` output (`layout:     us,ru`).
pub fn layouts_from_xkb(query: &str) -> usize {
    query
        .lines()
        .find_map(|l| l.strip_prefix("layout:"))
        .map(|v| v.split(',').filter(|x| !x.trim().is_empty()).count())
        .unwrap_or(1)
        .max(1)
}

/// The keyboard layouts this session has (Linux X11 only; 1 when unknown).
pub fn layouts_now() -> usize {
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("setxkbmap")
            .arg("-query")
            .output()
            .ok()
            .map(|o| layouts_from_xkb(&String::from_utf8_lossy(&o.stdout)))
            .unwrap_or(1)
    }
    #[cfg(not(target_os = "linux"))]
    {
        1
    }
}

/// The shortcuts that are registered now. While a new one is recorded the old
/// ones are off, or their keys would act and never reach the recorder. Stop
/// stays on as long as there is something to stop.
pub fn live(recording: bool, stoppable: bool) -> &'static [&'static str] {
    match (recording, stoppable) {
        (false, _) => &["talk", "open", "stop"],
        (true, true) => &["stop"],
        (true, false) => &[],
    }
}

/// Longest the shortcuts stay off without a word from the page that records:
/// a page that is gone cannot say that it is done.
pub const RECORDING_LEASE: Duration = Duration::from_secs(3);

/// Whether a new shortcut is being recorded, and when the page last said so.
#[derive(Default)]
pub struct Recorder(Mutex<Option<Instant>>);

impl Recorder {
    pub fn on(&self) -> bool {
        self.0.lock().unwrap().is_some()
    }
    /// The page records. True when that is new.
    pub fn renew(&self, now: Instant) -> bool {
        self.0.lock().unwrap().replace(now).is_none()
    }
    /// It is over. True when it was still on.
    pub fn end(&self) -> bool {
        self.0.lock().unwrap().take().is_some()
    }
    pub fn lapsed(&self, now: Instant) -> bool {
        self.0
            .lock()
            .unwrap()
            .is_some_and(|t| now.duration_since(t) > RECORDING_LEASE)
    }
}

/// Can this session register a global shortcut?
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum HotkeySupport {
    /// The OS lets the app register one (Windows, X11).
    Global,
    /// Wayland: no global shortcuts without the GlobalShortcuts portal, which
    /// this app does not use yet. The UI says so and offers the Talk button.
    Wayland,
    /// Registering failed (another program owns it, or the OS refused).
    Failed { detail: String },
}

pub fn support(get: &dyn Fn(&str) -> Option<String>) -> HotkeySupport {
    let wayland = get("XDG_SESSION_TYPE").is_some_and(|t| t.eq_ignore_ascii_case("wayland"))
        || get("WAYLAND_DISPLAY").is_some_and(|d| !d.is_empty());
    // XWayland sessions still have DISPLAY, but their global grabs do not see native Wayland windows.
    if cfg!(target_os = "linux") && wayland {
        HotkeySupport::Wayland
    } else {
        HotkeySupport::Global
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsing_and_canonical_text() {
        let s = Shortcut::parse("Ctrl + Shift+Space").unwrap();
        assert_eq!(s.text(), "ctrl+shift+space");
        assert_eq!(s.accelerator(), "Ctrl+Shift+Space");
        assert_eq!(Shortcut::parse("alt+f5").unwrap().accelerator(), "Alt+F5");
        assert_eq!(Shortcut::parse("cmd+k").unwrap().accelerator(), "Super+K");
        assert_eq!(Shortcut::parse("ctrl+7").unwrap().accelerator(), "Ctrl+7");
    }

    #[test]
    fn bad_shortcuts_are_refused() {
        for bad in [
            "",
            "space",
            "ctrl",
            "ctrl+",
            "ctrl+a+b",
            "ctrl+banana",
            "ctrl+f13",
            "ctrl+--x",
            "ctrl+space;rm",
        ] {
            assert!(Shortcut::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn system_shortcuts_are_flagged() {
        assert!(Shortcut::parse("ctrl+c").unwrap().conflict().is_some());
        assert!(Shortcut::parse("alt+f4").unwrap().conflict().is_some());
        assert!(Shortcut::parse("ctrl+space").unwrap().conflict().is_none());
        assert!(
            Shortcut::parse("shift+a").unwrap().conflict().is_some(),
            "typing a capital"
        );
        assert!(Shortcut::parse("shift+enter").unwrap().conflict().is_some());
        assert!(Shortcut::parse("shift+f5").unwrap().conflict().is_none());
        assert!(Shortcut::parse("ctrl+shift+a").unwrap().conflict().is_none());
    }

    #[test]
    fn the_default_avoids_the_input_source_switch_with_several_layouts() {
        assert_eq!(default_talk(1), "ctrl+space");
        assert_eq!(default_talk(2), "ctrl+shift+space");
        assert_eq!(layouts_from_xkb("rules: evdev\nlayout:     us,ru\nvariant:"), 2);
        assert_eq!(layouts_from_xkb("layout: us\n"), 1);
        assert_eq!(layouts_from_xkb(""), 1);
    }

    #[test]
    fn recording_turns_the_shortcuts_off_but_never_a_needed_stop() {
        assert_eq!(live(false, false), ["talk", "open", "stop"]);
        assert!(live(true, false).is_empty());
        assert_eq!(live(true, true), ["stop"]);
    }

    #[test]
    fn a_page_that_is_gone_does_not_keep_the_shortcuts_off() {
        let (r, start) = (Recorder::default(), Instant::now());
        assert!(!r.on() && !r.lapsed(start));
        assert!(r.renew(start) && !r.renew(start + Duration::from_secs(2)));
        assert!(!r.lapsed(start + Duration::from_secs(4)), "it said so two seconds ago");
        assert!(r.lapsed(start + Duration::from_secs(6)));
        assert!(r.on() && r.end() && !r.end());
    }

    #[test]
    fn wayland_has_no_global_shortcut() {
        let wl = |k: &str| (k == "XDG_SESSION_TYPE").then(|| "wayland".to_string());
        let x11 = |k: &str| (k == "XDG_SESSION_TYPE").then(|| "x11".to_string());
        assert_eq!(support(&x11), HotkeySupport::Global);
        if cfg!(target_os = "linux") {
            assert_eq!(support(&wl), HotkeySupport::Wayland);
        }
    }
}
