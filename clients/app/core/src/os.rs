//! The OS backend for the current platform, behind one factory so the bridge
//! and its tests never name an OS. Real backends are cfg-gated: Windows and
//! Linux only. `--fake` (or a test) uses the core's fakes, which never touch
//! the real screen, pointer or keyboard.
//!
//! The real backends are built on the thread that runs the session: they are
//! not `Send`.

use freefall_client_core::backend::Backends;
use freefall_client_core::fakes;
use freefall_client_core::privacy::TargetBinding;
use freefall_client_core::protocol::{DisplayInfo, Mode};
use freefall_client_core::runner::{FAKE_TARGET, RunHooks};

pub struct Prepared {
    pub backends: Backends,
    pub hooks: RunHooks,
    /// What the brain calls the shared app, when that is not the text it was
    /// chosen by (a path, a process number, an everyday name).
    pub app: Option<String>,
}

/// One running app the user can pick for Private mode.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct AppEntry {
    /// What picks this app and no other: hand it to `Bridge::ask`.
    pub ask: String,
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
            app: None,
            hooks: RunHooks::fake(),
        })
    }
    fn list_apps(&self) -> Result<Vec<AppEntry>, String> {
        Ok(vec![AppEntry {
            ask: "FixtureApp".into(),
            name: "FixtureApp".into(),
            pid: FAKE_TARGET.pid,
        }])
    }
    fn list_displays(&self) -> Result<Vec<DisplayEntry>, String> {
        let (backends, _) = fakes::backends(None);
        Ok(numbered(&backends.capture.displays()))
    }
}

/// The picker's list from each window's program name, process and its start
/// time, topmost first. Freefall itself (`own`) is not an app to share. Two
/// copies of one program are told apart by their process where `by_pid` can
/// pick one (Windows); a name alone would always give the topmost. The start
/// time goes along: what is asked for is kept in the history, and by the time
/// it runs again another program can have that process number.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
fn app_entries(windows: impl IntoIterator<Item = (String, u32, u64)>, own: u32, by_pid: bool) -> Vec<AppEntry> {
    let mut out: Vec<AppEntry> = Vec::new();
    let mut started = std::collections::HashMap::new();
    for (name, pid, start) in windows {
        started.insert(pid, start);
        if pid != own && !name.is_empty() && !out.iter().any(|a| a.pid == pid) {
            out.push(AppEntry {
                ask: name.clone(),
                name,
                pid,
            });
        }
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    if by_pid {
        let same = |a: &AppEntry, b: &AppEntry| a.name.to_lowercase() == b.name.to_lowercase();
        let twice: Vec<bool> = out
            .iter()
            .map(|a| out.iter().filter(|b| same(a, b)).count() > 1)
            .collect();
        for (a, twice) in out.iter_mut().zip(twice) {
            if twice {
                a.ask = format!("pid:{}:{}", a.pid, started[&a.pid]);
            }
        }
    }
    out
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
            app: None,
            hooks: RunHooks {
                target: real.target.unwrap_or(FAKE_TARGET),
                user_events: freefall_linux::user_monitor(monitor),
                consent: None,
                owner_token: None,
                mic: None,
                speaker: None,
                control: None,
                opener: None,
                base_url: None,
                window_changed: real.window_changed,
            },
        })
    }

    #[cfg(target_os = "linux")]
    fn list_apps(&self) -> Result<Vec<AppEntry>, String> {
        use freefall_linux::proc::ProcProbe;
        let x = freefall_linux::x11::X11::connect().map_err(|e| {
            format!("the app list needs X11 (or XWayland); on Wayland the portal asks which window: {e}")
        })?;
        let names = x
            .candidates(&ProcProbe)
            .into_iter()
            .filter_map(|c| Some((c.names.first()?.clone(), c.binding.pid, c.binding.start_time)));
        Ok(app_entries(names, std::process::id(), false))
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
        // No `win::init` here: a call from the window's own thread, which has
        // another kind of COM apartment, would fail. The list needs only the
        // DPI awareness the app's window already set.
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
        let target = not_ours(
            private.map(freefall_windows::win::find_target).transpose()?,
            std::process::id(),
        )?;
        let app = target.zip(private).map(|(t, name)| {
            let image = freefall_windows::win::probe::image_path(t.pid);
            freefall_windows::names::shared_as(name, image.as_deref())
        });
        if let (Some(t), Some(name)) = (target, app.as_deref())
            && freefall_windows::win::probe::outranked(t.pid)
        {
            // A task that could do nothing there fails at once, saying why.
            freefall_windows::elevated::before_the_run(name, mode)?;
        }
        let backends = freefall_windows::win::backends(target, mode == Mode::Background)?;
        let monitor = freefall_windows::win::monitor::Monitor::start()?;
        Ok(Prepared {
            backends,
            app,
            hooks: RunHooks {
                target: target.unwrap_or(FAKE_TARGET),
                user_events: Box::new(move || monitor.drain()),
                consent: None,
                owner_token: None,
                mic: Some(Box::new(freefall_windows::win::audio::open_mic)),
                speaker: None,
                control: None,
                opener: Some(Box::new(freefall_windows::win::open::open_line)),
                base_url: None,
                window_changed: None,
            },
        })
    }

    #[cfg(windows)]
    fn list_apps(&self) -> Result<Vec<AppEntry>, String> {
        use freefall_windows::win::probe;
        let names = probe::windows().into_iter().filter_map(|(_, w)| {
            let path = probe::image_path(w.owner.pid)?;
            let name = freefall_windows::names::program(&path).to_string();
            Some((name, w.owner.pid, w.owner.start_time))
        });
        Ok(app_entries(names, std::process::id(), true))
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
    fn a_target_that_is_this_app_is_refused() {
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

    #[test]
    fn the_picker_leaves_freefall_out_and_tells_two_copies_apart() {
        let windows = [
            ("Notepad", 5),
            ("freefall", 9),
            ("Editor", 7),
            ("notepad", 6),
            ("Notepad", 5),
            ("", 8),
        ];
        let list = |by_pid| -> Vec<(String, u32)> {
            app_entries(windows.map(|(n, p)| (n.to_string(), p, 100 + u64::from(p))), 9, by_pid)
                .into_iter()
                .map(|a| (a.ask, a.pid))
                .collect()
        };
        let want = |v: [(&str, u32); 3]| v.map(|(n, p)| (n.to_string(), p)).to_vec();
        assert_eq!(list(true), want([("Editor", 7), ("pid:5:105", 5), ("pid:6:106", 6)]));
        assert_eq!(list(false), want([("Editor", 7), ("Notepad", 5), ("notepad", 6)]));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_declares_the_linux_platform() {
        assert!(OsFactory.client_name().starts_with("freefall-linux/"));
        assert_eq!(OsFactory.label(), "linux");
    }
}
