//! What this OS needs before Freefall can see and act, as rows the onboarding
//! page shows. Probes are injected, so the logic is tested with fakes; the
//! real probes (a D-Bus name check on Linux) run only on that OS.
//!
//! - Windows: nothing has to be granted for the screen, the accessibility tree
//!   or input; the microphone is allowed in Windows Settings (the first use
//!   asks). The one limit to know: Windows hides input to elevated windows, so
//!   Esc twice may not reach Freefall while an administrator window has focus.
//! - Linux: screen capture on Wayland goes through a portal prompt; the
//!   accessibility tree needs the AT-SPI bus (Private mode); a tray icon needs a
//!   tray host (GNOME needs the AppIndicator extension); the microphone needs a
//!   recorder (`pw-record` or `arecord`).

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// In order.
    Ok,
    /// Missing: the page says what to do.
    Missing,
    /// Cannot be checked from here; read the note.
    Unknown,
    /// Nothing to do, a limit worth knowing.
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Row {
    /// Stable id; the UI has Dutch and English text for `perm.<id>.title` and `perm.<id>.<state>`.
    pub id: &'static str,
    pub state: State,
}

/// What the checks look at. Real on this OS, fake in tests.
pub trait Probe {
    fn session(&self) -> Session;
    /// The accessibility bus (AT-SPI) answers.
    fn atspi(&self) -> bool;
    /// A tray host (StatusNotifierWatcher) is on the session bus.
    fn tray_host(&self) -> bool;
    /// The xdg-desktop-portal service is on the session bus.
    fn portal(&self) -> bool;
    /// A microphone recorder program exists (`pw-record` or `arecord`).
    fn recorder(&self) -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Session {
    X11,
    Wayland,
    None,
}

pub fn check_linux(p: &dyn Probe) -> Vec<Row> {
    let session = p.session();
    let row = |id, ok: bool| Row {
        id,
        state: if ok { State::Ok } else { State::Missing },
    };
    vec![
        Row {
            id: "display",
            state: if session == Session::None {
                State::Missing
            } else {
                State::Ok
            },
        },
        // X11 captures directly; Wayland asks through the portal each session.
        match session {
            Session::Wayland => row("portal", p.portal()),
            _ => Row {
                id: "portal",
                state: State::Info,
            },
        },
        row("atspi", p.atspi()),
        row("tray", p.tray_host()),
        row("recorder", p.recorder()),
    ]
}

pub fn check_windows(mic_known: Option<bool>) -> Vec<Row> {
    vec![
        Row {
            id: "screen",
            state: State::Info,
        },
        Row {
            id: "microphone",
            state: match mic_known {
                Some(true) => State::Ok,
                Some(false) => State::Missing,
                None => State::Unknown,
            },
        },
        Row {
            id: "elevated",
            state: State::Info,
        },
    ]
}

/// Every row that must be right is right (Info and Unknown never block).
pub fn all_ok(rows: &[Row]) -> bool {
    rows.iter().all(|r| !matches!(r.state, State::Missing))
}

/// The user, or who runs this PC, turned the microphone off for this app.
pub fn microphone_refused() -> bool {
    #[cfg(windows)]
    return freefall_windows::win::consent_status("microphone").is_err();
    #[cfg(not(windows))]
    false
}

/// The rows for this machine.
pub fn check_now() -> Vec<Row> {
    #[cfg(target_os = "linux")]
    {
        check_linux(&linux::RealProbe)
    }
    #[cfg(windows)]
    {
        check_windows(Some(!microphone_refused()))
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        Vec::new()
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{Probe, Session};

    pub struct RealProbe;

    /// Does a session-bus name have an owner? One blocking call, no signals.
    fn has_owner(name: &str) -> bool {
        use zbus::blocking::Connection;
        let Ok(c) = Connection::session() else { return false };
        c.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "NameHasOwner",
            &(name,),
        )
        .ok()
        .and_then(|m| m.body().deserialize::<bool>().ok())
        .unwrap_or(false)
    }

    fn on_path(program: &str) -> bool {
        std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).any(|d| d.is_absolute() && d.join(program).is_file()))
            .unwrap_or(false)
    }

    impl Probe for RealProbe {
        fn session(&self) -> Session {
            let get = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
            if get("WAYLAND_DISPLAY").is_some() {
                Session::Wayland
            } else if get("DISPLAY").is_some() {
                Session::X11
            } else {
                Session::None
            }
        }
        fn atspi(&self) -> bool {
            has_owner("org.a11y.Bus")
        }
        fn tray_host(&self) -> bool {
            has_owner("org.kde.StatusNotifierWatcher")
        }
        fn portal(&self) -> bool {
            has_owner("org.freedesktop.portal.Desktop")
        }
        fn recorder(&self) -> bool {
            on_path("pw-record") || on_path("arecord")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        session: Session,
        atspi: bool,
        tray: bool,
        portal: bool,
        recorder: bool,
    }
    impl Probe for Fake {
        fn session(&self) -> Session {
            self.session
        }
        fn atspi(&self) -> bool {
            self.atspi
        }
        fn tray_host(&self) -> bool {
            self.tray
        }
        fn portal(&self) -> bool {
            self.portal
        }
        fn recorder(&self) -> bool {
            self.recorder
        }
    }

    fn states(rows: &[Row]) -> Vec<(&'static str, State)> {
        rows.iter().map(|r| (r.id, r.state)).collect()
    }

    #[test]
    fn a_healthy_x11_desktop_needs_nothing() {
        let rows = check_linux(&Fake {
            session: Session::X11,
            atspi: true,
            tray: true,
            portal: false,
            recorder: true,
        });
        assert!(all_ok(&rows));
        assert_eq!(rows[1].state, State::Info, "X11 captures without a portal");
    }

    #[test]
    fn wayland_needs_the_portal_and_gnome_needs_a_tray_host() {
        let rows = check_linux(&Fake {
            session: Session::Wayland,
            atspi: true,
            tray: false,
            portal: false,
            recorder: true,
        });
        assert_eq!(
            states(&rows),
            [
                ("display", State::Ok),
                ("portal", State::Missing),
                ("atspi", State::Ok),
                ("tray", State::Missing),
                ("recorder", State::Ok)
            ]
        );
        assert!(!all_ok(&rows));
    }

    #[test]
    fn no_graphical_session_is_missing() {
        let rows = check_linux(&Fake {
            session: Session::None,
            atspi: false,
            tray: false,
            portal: false,
            recorder: false,
        });
        assert_eq!(rows[0].state, State::Missing);
    }

    #[test]
    fn windows_has_nothing_to_grant_but_says_the_elevated_limit() {
        let rows = check_windows(None);
        assert!(all_ok(&rows));
        assert!(rows.iter().any(|r| r.id == "elevated" && r.state == State::Info));
        assert!(!all_ok(&check_windows(Some(false))));
    }
}
