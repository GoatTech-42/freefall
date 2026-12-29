//! The OS backend for the current platform, behind one factory so the bridge
//! and its tests never name an OS. Real backends are cfg-gated: Windows and
//! Linux only. `--fake` (or a test) uses the core's fakes, which never touch
//! the real screen, pointer or keyboard.
//!
//! The real backends are built on the thread that runs the session: they are
//! not `Send`.

use freefall_client_core::backend::Backends;
use freefall_client_core::fakes;
use freefall_client_core::protocol::{DisplayInfo, Mode};
use freefall_client_core::runner::{FAKE_TARGET, RunHooks};

pub struct Prepared {
    pub backends: Backends,
    pub hooks: RunHooks,
}

/// One running app the user can pick for Private mode.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct AppEntry {
    pub name: String,
    pub pid: u32,
}

/// One display the user can pick for the full screen.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct DisplayEntry {
    /// The number the brain and the messages call it by, for now.
    pub id: u32,
    /// Its name, such as "DELL U2720Q", or "Display 2".
    pub name: String,
    pub primary: bool,
    /// `[x, y, w, h]`: where it is among the others, to draw them.
    pub bounds: [f64; 4],
    /// What to remember and hand to `Bridge::set_display`: numbers can change
    /// between two tasks, this names the same screen.
    pub key: String,
}

pub trait BackendFactory: Send + Sync {
    /// `client` in session.create. Its prefix tells the brain the platform.
    fn client_name(&self) -> String;
    /// A short label for the UI and tests: "fake", "linux", "windows".
    fn label(&self) -> &'static str;
    /// Build the backends for one task: full screen, or Private mode bound to
    /// the app `private` names (fails closed when it cannot be resolved).
    fn build(&self, mode: Mode, private: Option<&str>) -> Result<Prepared, String>;
    /// Running apps with a window, for the Private mode picker.
    fn list_apps(&self) -> Result<Vec<AppEntry>, String>;
    /// The connected displays, the main one first at the start of a run.
    fn list_displays(&self) -> Result<Vec<DisplayEntry>, String> {
        Err("this computer's displays cannot be listed".into())
    }
}

/// The fake backends: a fixture frame, a scripted tree, an input recorder.
pub struct FakeFactory;

impl BackendFactory for FakeFactory {
    fn client_name(&self) -> String {
        #[cfg(target_os = "linux")]
        return freefall_linux::CLIENT_NAME.to_string();
        #[cfg(windows)]
        return freefall_windows::CLIENT_NAME.to_string();
        #[cfg(not(any(target_os = "linux", windows)))]
        return "freefall-fake/0.2".to_string();
    }
    fn label(&self) -> &'static str {
        "fake"
    }
    fn build(&self, _mode: Mode, private: Option<&str>) -> Result<Prepared, String> {
        let (backends, h) = fakes::backends(private.map(|_| FAKE_TARGET));
        // Typed text shows on the next frame, as on a real screen: the brain
        // does not take an action that changed nothing as done.
        *h.shows_input.borrow_mut() = true;
        Ok(Prepared {
            backends,
            hooks: RunHooks::fake(),
        })
    }
    fn list_apps(&self) -> Result<Vec<AppEntry>, String> {
        Ok(vec![AppEntry {
            name: "FixtureApp".into(),
            pid: FAKE_TARGET.pid,
        }])
    }
    fn list_displays(&self) -> Result<Vec<DisplayEntry>, String> {
        let (backends, _) = fakes::backends(None);
        Ok(numbered(&backends.capture.displays()))
    }
}

/// Displays without a name of their own: by number, and told apart by where
/// they are.
fn numbered(displays: &[DisplayInfo]) -> Vec<DisplayEntry> {
    displays
        .iter()
        .map(|d| {
            let bounds = [d.origin[0], d.origin[1], d.width_pt, d.height_pt];
            DisplayEntry {
                id: d.id,
                name: format!("Display {}", d.id),
                primary: d.id == 1,
                bounds,
                key: bounds.map(|v| v.to_string()).join(","),
            }
        })
        .collect()
}

/// The real backends of this OS.
pub struct OsFactory;

impl BackendFactory for OsFactory {
    fn client_name(&self) -> String {
        FakeFactory.client_name()
    }

    fn label(&self) -> &'static str {
        if cfg!(target_os = "linux") {
            "linux"
        } else if cfg!(windows) {
            "windows"
        } else {
            "unsupported"
        }
    }

    #[cfg(target_os = "linux")]
    fn build(&self, mode: Mode, private: Option<&str>) -> Result<Prepared, String> {
        let real = freefall_linux::real_backends(mode, private)?;
        let monitor = freefall_linux::require_monitor(mode, real.monitor)
            .map_err(|why| freefall_linux::with_cause(why, real.monitor_error))?;
        Ok(Prepared {
            backends: real.backends,
            hooks: RunHooks {
                target: real.target.unwrap_or(FAKE_TARGET),
                user_events: freefall_linux::user_monitor(monitor),
                consent: None,
                owner_token: None,
                mic: None,
                speaker: None,
                control: None,
                opener: None,
            },
        })
    }

    #[cfg(target_os = "linux")]
    fn list_apps(&self) -> Result<Vec<AppEntry>, String> {
        use freefall_linux::proc::ProcProbe;
        let x = freefall_linux::x11::X11::connect().map_err(|e| {
            format!("the app list needs X11 (or XWayland); on Wayland the portal asks which window: {e}")
        })?;
        let mut out: Vec<AppEntry> = Vec::new();
        for c in x.candidates(&ProcProbe) {
            if let Some(name) = c.names.first().filter(|n| !n.is_empty())
                && !out.iter().any(|a| a.pid == c.binding.pid)
            {
                out.push(AppEntry {
                    name: name.clone(),
                    pid: c.binding.pid,
                });
            }
        }
        out.sort_by_key(|a| a.name.to_lowercase());
        Ok(out)
    }

    #[cfg(target_os = "linux")]
    fn list_displays(&self) -> Result<Vec<DisplayEntry>, String> {
        let x = freefall_linux::x11::X11::connect()
            .map_err(|e| format!("the displays are listed on X11; on Wayland the portal asks which screen: {e}"))?;
        let info = |(i, m): (usize, &[f64; 4])| DisplayInfo {
            id: i as u32 + 1,
            width_pt: m[2],
            height_pt: m[3],
            scale: 1.0,
            origin: [m[0], m[1]],
        };
        Ok(numbered(&x.monitors().iter().enumerate().map(info).collect::<Vec<_>>()))
    }

    #[cfg(windows)]
    fn list_displays(&self) -> Result<Vec<DisplayEntry>, String> {
        freefall_windows::win::init()?;
        let list = freefall_windows::win::displays::list()?;
        let entry = |d: freefall_windows::displays::Display| DisplayEntry {
            id: d.id,
            name: d.name,
            primary: d.primary,
            bounds: d.bounds,
            key: d.key,
        };
        Ok(list.into_iter().map(entry).collect())
    }

    // Unverified: written against clients/windows/src/lib.rs `real`, type-checked
    // only by CI on Windows (not run on this Linux machine).
    #[cfg(windows)]
    fn build(&self, mode: Mode, private: Option<&str>) -> Result<Prepared, String> {
        freefall_windows::win::init()?;
        let target = private.map(freefall_windows::win::find_target).transpose()?;
        if let (Some(t), Some(name)) = (target, private)
            && freefall_windows::win::probe::outranked(t.pid)
        {
            // A task that could do nothing there fails at once, saying why.
            freefall_windows::elevated::before_the_run(name, mode)?;
        }
        let backends = freefall_windows::win::backends(target, mode == Mode::Background)?;
        let monitor = freefall_windows::win::monitor::Monitor::start()?;
        Ok(Prepared {
            backends,
            hooks: RunHooks {
                target: target.unwrap_or(FAKE_TARGET),
                user_events: Box::new(move || monitor.drain()),
                consent: None,
                owner_token: None,
                mic: Some(Box::new(freefall_windows::win::audio::open_mic)),
                speaker: None,
                control: None,
                opener: Some(Box::new(freefall_windows::win::open::open)),
            },
        })
    }

    #[cfg(windows)]
    fn list_apps(&self) -> Result<Vec<AppEntry>, String> {
        use freefall_windows::win::probe;
        let mut out: Vec<AppEntry> = Vec::new();
        for (_, w) in probe::windows() {
            let pid = w.owner.pid;
            let name = probe::image_path(pid).and_then(|p| {
                std::path::Path::new(&p)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
            });
            if let Some(name) = name
                && !out.iter().any(|a| a.pid == pid)
            {
                out.push(AppEntry { name, pid });
            }
        }
        out.sort_by_key(|a| a.name.to_lowercase());
        Ok(out)
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    fn list_apps(&self) -> Result<Vec<AppEntry>, String> {
        Err("the app list runs on Windows and Linux".into())
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    fn build(&self, _mode: Mode, _private: Option<&str>) -> Result<Prepared, String> {
        Err("the real backends of this app run on Windows and Linux; the macOS app is the Swift one (use --fake to try the shell)".into())
    }
}

/// Open a web page in the user's browser. Only https, and only addresses the
/// app itself holds (the callers pass a provider id, never text from the UI).
pub fn open_page(url: &'static str) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("not a web page".into());
    }
    #[cfg(windows)]
    return freefall_windows::win::open::open(url).map(|_| ());
    #[cfg(target_os = "linux")]
    return std::process::Command::new("xdg-open")
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|mut child| {
            // Reaped in the background: xdg-open may live as long as the browser.
            std::thread::spawn(move || child.wait());
        })
        .map_err(|e| format!("could not open the browser: {e}"));
    #[cfg(not(any(windows, target_os = "linux")))]
    Err("opening a page is not supported here".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fake_factory_builds_without_touching_the_machine() {
        let p = FakeFactory.build(Mode::DryRun, None).unwrap();
        assert_eq!(p.backends.capture.displays().len(), 1);
        assert_eq!(FakeFactory.label(), "fake");
        assert!(FakeFactory.client_name().starts_with("freefall-"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_declares_the_linux_platform() {
        assert!(OsFactory.client_name().starts_with("freefall-linux/"));
        assert_eq!(OsFactory.label(), "linux");
    }
}
