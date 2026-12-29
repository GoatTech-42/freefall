//! The OS backend for the current platform, behind one factory so the bridge
//! and its tests never name an OS. Real backends are cfg-gated: Windows and
//! Linux only. `--fake` (or a test) uses the core's fakes, which never touch
//! the real screen, pointer or keyboard.
//!
//! The real backends are built on the thread that runs the session: they are
//! not `Send`.

use freefall_client_core::backend::Backends;
use freefall_client_core::fakes;
use freefall_client_core::protocol::{Mode, TargetBinding};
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
}

/// The list to pick from, by name, without this app itself: a task in its own
/// window would press its own buttons.
fn others(mut apps: Vec<AppEntry>, me: u32) -> Vec<AppEntry> {
    apps.retain(|a| a.pid != me);
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

/// The app a task is limited to, unless its name found this app itself.
fn not_ours(target: Option<TargetBinding>, me: u32) -> Result<Option<TargetBinding>, String> {
    match target {
        Some(t) if t.pid == me => Err("Freefall does not work in its own window. Choose another app.".into()),
        t => Ok(t),
    }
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
        not_ours(real.target, std::process::id())?;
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
        Ok(others(out, std::process::id()))
    }

    // Unverified: written against clients/windows/src/lib.rs `real`, type-checked
    // only by CI on Windows (not run on this Linux machine).
    #[cfg(windows)]
    fn build(&self, mode: Mode, private: Option<&str>) -> Result<Prepared, String> {
        freefall_windows::win::init()?;
        let target = not_ours(
            private.map(freefall_windows::win::find_target).transpose()?,
            std::process::id(),
        )?;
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
        Ok(others(out, std::process::id()))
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

/// The window in front, when it belongs to another program (Windows; None elsewhere).
pub fn other_in_front() -> Option<isize> {
    #[cfg(windows)]
    return freefall_windows::win::front::other();
    #[cfg(not(windows))]
    None
}

/// Give the keyboard back when a window of this app has it: to `window`, else
/// to the app right behind. False: this app is still in front. Elsewhere the
/// window manager does it when the window hides.
pub fn give_front_back(window: Option<isize>) -> bool {
    #[cfg(windows)]
    return freefall_windows::win::front::give_back(window);
    #[cfg(not(windows))]
    {
        let _ = window;
        true
    }
}

/// Open a web page in the user's browser. Only https, and only addresses the
/// app itself holds (the callers pass a provider id, never text from the UI).
pub fn open_page(url: &'static str) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("not a web page".into());
    }
    hand_over(url)
}

/// Show one of the app's own folders in the file manager.
pub fn open_folder(dir: &std::path::Path) -> Result<(), String> {
    if !dir.is_absolute() || !dir.is_dir() {
        return Err("there is no such folder yet".into());
    }
    hand_over(&dir.to_string_lossy())
}

/// The page of Windows Settings where apps are allowed to use the microphone.
pub fn open_microphone_settings() -> Result<(), String> {
    if !cfg!(windows) {
        return Err("that page is in Windows Settings".into());
    }
    hand_over("ms-settings:privacy-microphone")
}

/// The program this computer opens `what` with.
fn hand_over(what: &str) -> Result<(), String> {
    #[cfg(windows)]
    return freefall_windows::win::open::open(what).map(|_| ());
    #[cfg(target_os = "linux")]
    return std::process::Command::new("xdg-open")
        .arg(what)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|mut child| {
            // Reaped in the background: xdg-open may live as long as the browser.
            std::thread::spawn(move || child.wait());
        })
        .map_err(|e| format!("could not open it: {e}"));
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = what;
        Err("opening it is not supported here".into())
    }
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

    #[test]
    fn this_app_is_not_in_its_own_list_and_not_a_target() {
        let app = |name: &str, pid| AppEntry { name: name.into(), pid };
        let list = others(vec![app("notepad", 1), app("freefall-app", 7), app("Excel", 2)], 7);
        assert_eq!(list, [app("Excel", 2), app("notepad", 1)]);
        let at = |pid| Some(TargetBinding { pid, start_time: 1 });
        assert!(not_ours(at(7), 7).is_err());
        assert_eq!(not_ours(at(1), 7), Ok(at(1)));
        assert_eq!(not_ours(None, 7), Ok(None));
    }

    #[test]
    fn only_a_folder_that_is_there_is_opened() {
        for no in ["relative", "/no/such/folder", "https://example.com", file!()] {
            assert!(open_folder(std::path::Path::new(no)).is_err(), "{no}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_declares_the_linux_platform() {
        assert!(OsFactory.client_name().starts_with("freefall-linux/"));
        assert_eq!(OsFactory.label(), "linux");
    }
}
