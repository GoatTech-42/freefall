//! Freefall desktop app shell (Tauri 2).
//!
//! A tray / menu-bar item opens a popover window (ask field, mode switch,
//! task list with Stop, brain status line). Everything else is in
//! `freefall-app-core`: the brain launcher, the session bridge (the existing
//! `freefall-client-core` session with the OS backend), key storage and i18n.
//!
//! `--fake` runs with the fake backends and an in-memory key store: nothing
//! on this machine is captured or touched and the OS credential store is not
//! read. Windows and macOS behaviour of this shell is not verified.

mod extra;
mod system;

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use freefall_app_core::brain::{self, BrainManager, BrainStatus};
use freefall_app_core::bridge::{AppError, Bridge, BridgeConfig, EventSink, MODES, TaskInfo};
use freefall_app_core::history::History;
use freefall_app_core::hotkey::HotkeySupport;
use freefall_app_core::i18n::{self, Lang};
use freefall_app_core::keys::KeyStore;
use freefall_app_core::mic;
use freefall_app_core::onboarding::Flow;
use freefall_app_core::os::AppEntry;
use freefall_app_core::os::{BackendFactory, FakeFactory, OsFactory};
use freefall_app_core::overlay::OverlayModel;
use freefall_app_core::settings::SettingsStore;
use freefall_app_core::speech::{self, Voice};
use freefall_app_core::voice::Ptt;
use freefall_client_core::protocol::DEFAULT_BRAIN_URL;
use freefall_client_core::ui::CompanionState;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WindowEvent};

const POPOVER: &str = "popover";
const OVERLAY: &str = "overlay";
const PILL: &str = "pill";
/// Logical size of the confirm pill window.
const PILL_SIZE: (f64, f64) = (460.0, 200.0);
/// Logical width of the bar (the popover); its height follows the content.
const BAR_WIDTH: f64 = 640.0;
/// When the bar last hid because it lost focus: a tray click that caused the
/// blur must not show it again at once.
static BLUR_HIDDEN: Mutex<Option<std::time::Instant>> = Mutex::new(None);
/// How long a finished task's companion and drawings stay before the overlay hides.
const LINGER: std::time::Duration = std::time::Duration::from_secs(6);
/// A task may run this long (seconds) before the client gives up.
const TASK_SECONDS: u64 = 86_400;

pub(crate) struct App {
    lang: Lang,
    pub(crate) fake: bool,
    brain: Mutex<BrainManager>,
    bridge: Bridge,
    keys: KeyStore,
    pub(crate) settings: SettingsStore,
    pub(crate) history: History,
    pub(crate) ptt: Arc<Ptt>,
    pub(crate) voice: Arc<Voice>,
    pub(crate) mic_label: &'static str,
    /// The popover's mode and app, for the talk key.
    pub(crate) context: Mutex<(String, Option<String>)>,
    pub(crate) hotkey: Mutex<HotkeySupport>,
    pub(crate) cancel_install: Mutex<Option<Arc<AtomicBool>>>,
    pub(crate) flow: Mutex<Option<Flow>>,
    e2e_guide: bool,
    e2e_ui_ready: AtomicBool,
}

struct Sink {
    app: AppHandle,
    settings: SettingsStore,
    history: History,
    voice: Arc<Voice>,
}

impl EventSink for Sink {
    fn task_changed(&self, task: &TaskInfo) {
        if task.state != freefall_app_core::bridge::TaskState::Running
            && let Some(app) = self.app.try_state::<Arc<App>>()
            && (task.state != freefall_app_core::bridge::TaskState::Done || !app.ptt.live())
        {
            app.ptt.abort_task(task.id);
        }
        self.history.record(task);
        let _ = self.app.emit_to(POPOVER, "task-changed", task);
    }

    fn said(&self, text: &str) {
        // Don't let a spoken reply become the next voice command.
        if self.app.try_state::<Arc<App>>().is_some_and(|app| app.ptt.live()) {
            return;
        }
        let s = self.settings.get();
        if let Err(e) = self.voice.said(s.voice_on, s.voice_rate, text) {
            eprintln!("spoken reply: {e}");
        }
    }

    fn speech_stop(&self) {
        self.voice.stop();
    }

    fn overlay_changed(&self, m: &OverlayModel) {
        for label in [OVERLAY, PILL, POPOVER] {
            let _ = self.app.emit_to(label, "overlay-model", m);
        }
        let failed = apply_overlay_windows(&self.app, m);
        let _ = self.app.emit_to(POPOVER, "overlay-window-error", failed);
        // A finished task's overlay hides after a while unless something new came.
        if matches!(
            m.state,
            CompanionState::Done | CompanionState::Error | CompanionState::Paused
        ) {
            let (handle, rev) = (self.app.clone(), m.rev);
            std::thread::spawn(move || {
                std::thread::sleep(LINGER);
                if let Some(app) = handle.try_state::<Arc<App>>() {
                    let now = app.bridge.overlay();
                    if now.rev == rev {
                        hide(&handle, OVERLAY);
                    }
                }
            });
        }
    }
}

fn hide(app: &AppHandle, label: &str) {
    if let Some(w) = app.get_webview_window(label) {
        let _ = w.hide();
    }
}

fn dismiss_overlay(w: &tauri::WebviewWindow) -> bool {
    let hide_error = w.hide().is_err();
    #[cfg(windows)]
    {
        let still_visible = !windows_overlay::hidden(w);
        if still_visible {
            let _ = w.destroy();
            let _ = windows_overlay::hidden(w);
        }
        hide_error || still_visible
    }
    #[cfg(not(windows))]
    {
        if hide_error {
            let _ = w.destroy();
        }
        hide_error
    }
}

/// Show the overlay while there is something to show (click-through, over the
/// captured monitor) and the confirm pill while a confirmation is open.
fn apply_overlay_windows(app: &AppHandle, m: &OverlayModel) -> bool {
    let failed = match app.get_webview_window(OVERLAY) {
        Some(w) if m.state == CompanionState::Idle && m.drawings.is_empty() => dismiss_overlay(&w),
        Some(w) => {
            let mut failed = false;
            let mut failure_reason = None;
            if let Some([x, y, width, height]) = m.display {
                if w.set_position(tauri::PhysicalPosition::new(x as i32, y as i32))
                    .is_err()
                {
                    failed = true;
                    failure_reason = Some("set-position");
                } else if w
                    .set_size(tauri::PhysicalSize::new(width as u32, height as u32))
                    .is_err()
                {
                    failed = true;
                    failure_reason = Some("set-size");
                }
            } else if let Ok(Some(mon)) = w.primary_monitor() {
                if w.set_position(*mon.position()).is_err() {
                    failed = true;
                    failure_reason = Some("set-primary-monitor-position");
                } else if w.set_size(*mon.size()).is_err() {
                    failed = true;
                    failure_reason = Some("set-primary-monitor-size");
                }
            }

            #[cfg(windows)]
            {
                #[cfg(debug_assertions)]
                let force_failure = std::env::var_os("FREEFALL_TEST_FAIL_OVERLAY_CLICK_THROUGH").is_some();
                #[cfg(not(debug_assertions))]
                let force_failure = false;
                if !failed && (force_failure || w.set_ignore_cursor_events(true).is_err()) {
                    failed = true;
                    failure_reason = Some(if force_failure {
                        "forced-test-failure"
                    } else {
                        "set-ignore-cursor-events"
                    });
                }
                if !failed && !windows_overlay::transparent_style_ready(&w) {
                    failed = true;
                    failure_reason = Some("transparent-style-not-ready");
                }
                if !failed && w.show().is_err() {
                    failed = true;
                    failure_reason = Some("show-window");
                }
                if !failed && !windows_overlay::visible(&w) {
                    failed = true;
                    failure_reason = Some("window-not-visible");
                }
                if !failed && !windows_overlay::hit_test_passes(app, &w) {
                    failed = true;
                    failure_reason = Some("hit-test-failed");
                }
            }
            #[cfg(not(windows))]
            {
                // On Linux the input region can only be set on a visible window.
                if !failed && w.show().is_err() {
                    failed = true;
                    failure_reason = Some("show-window");
                }
                if !failed && w.set_ignore_cursor_events(true).is_err() {
                    failed = true;
                    failure_reason = Some("set-ignore-cursor-events");
                }
            }
            if failed {
                if let Some(reason) = failure_reason {
                    eprintln!("Freefall overlay setup failed at {reason}; hiding the overlay.");
                }
                dismiss_overlay(&w);
            }
            failed
        }
        None => {
            let needed = m.state != CompanionState::Idle || !m.drawings.is_empty();
            if needed {
                eprintln!("Freefall overlay setup failed: overlay window is missing.");
            }
            needed
        }
    };
    if let Some(w) = app.get_webview_window(PILL) {
        if m.confirm.is_some() {
            // A fixed logical size, bottom centre of the primary monitor.
            let _ = w.set_size(tauri::LogicalSize::new(PILL_SIZE.0, PILL_SIZE.1));
            if let Ok(Some(mon)) = w.primary_monitor() {
                let k = mon.scale_factor();
                let (pw, ph) = ((PILL_SIZE.0 * k) as i32, (PILL_SIZE.1 * k) as i32);
                let p = mon.position();
                let x = p.x + (mon.size().width as i32 - pw) / 2;
                let y = p.y + mon.size().height as i32 - ph - (60.0 * k) as i32;
                let _ = w.set_position(tauri::PhysicalPosition::new(x, y));
            }
            let _ = w.show();
            let _ = w.set_focus();
        } else {
            let _ = w.hide();
        }
    }
    failed
}

#[cfg(windows)]
mod windows_overlay {
    use std::time::{Duration, Instant};

    use tauri::{AppHandle, Manager, WebviewWindow};

    use super::{PILL, POPOVER};

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    const GWL_EXSTYLE: i32 = -20;
    const GA_ROOT: u32 = 2;
    const WS_EX_TRANSPARENT: u32 = 0x20;
    const WS_EX_LAYERED: u32 = 0x80000;

    #[link(name = "user32")]
    unsafe extern "system" {
        #[link_name = "GetWindowLongPtrW"]
        fn get_window_long_ptr_w(hwnd: isize, index: i32) -> isize;
        #[link_name = "WindowFromPoint"]
        fn window_from_point(point: Point) -> isize;
        #[link_name = "GetAncestor"]
        fn get_ancestor(hwnd: isize, flags: u32) -> isize;
        #[link_name = "IsWindowVisible"]
        fn is_window_visible(hwnd: isize) -> i32;
    }

    fn hwnd(window: &WebviewWindow) -> Option<isize> {
        window.hwnd().ok().map(|h| h.0 as isize).filter(|h| *h != 0)
    }

    fn inside(window: Option<&WebviewWindow>, x: i32, y: i32) -> bool {
        window.is_some_and(|w| {
            w.is_visible().unwrap_or(false)
                && w.outer_position()
                    .ok()
                    .zip(w.outer_size().ok())
                    .is_some_and(|(p, s)| x >= p.x && x < p.x + s.width as i32 && y >= p.y && y < p.y + s.height as i32)
        })
    }

    pub fn transparent_style_ready(window: &WebviewWindow) -> bool {
        let Some(hwnd) = hwnd(window) else {
            return false;
        };
        let deadline = Instant::now() + Duration::from_millis(500);
        loop {
            let style = unsafe { get_window_long_ptr_w(hwnd, GWL_EXSTYLE) } as u32;
            if style & (WS_EX_TRANSPARENT | WS_EX_LAYERED) == (WS_EX_TRANSPARENT | WS_EX_LAYERED) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn visible(window: &WebviewWindow) -> bool {
        let Some(hwnd) = hwnd(window) else {
            return false;
        };
        let deadline = Instant::now() + Duration::from_millis(500);
        loop {
            if unsafe { is_window_visible(hwnd) } != 0 {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn hidden(window: &WebviewWindow) -> bool {
        let Some(hwnd) = hwnd(window) else {
            return true;
        };
        let deadline = Instant::now() + Duration::from_millis(500);
        loop {
            if unsafe { is_window_visible(hwnd) } == 0 {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn hit_test_passes(app: &AppHandle, window: &WebviewWindow) -> bool {
        let Some(hwnd) = hwnd(window) else {
            return false;
        };
        let (Ok(position), Ok(size)) = (window.outer_position(), window.outer_size()) else {
            return false;
        };
        let popover = app.get_webview_window(POPOVER);
        let pill = app.get_webview_window(PILL);
        let mut tested = false;
        for x_tenths in 1..=9 {
            for y_tenths in 1..=9 {
                let x = position.x + size.width as i32 * x_tenths / 10;
                let y = position.y + size.height as i32 * y_tenths / 10;
                if inside(popover.as_ref(), x, y) || inside(pill.as_ref(), x, y) {
                    continue;
                }
                tested = true;
                let hit = unsafe { window_from_point(Point { x, y }) };
                if hit == 0 || unsafe { get_ancestor(hit, GA_ROOT) } == hwnd {
                    return false;
                }
            }
        }
        tested
    }
}

#[derive(serde::Serialize)]
struct Boot {
    lang: &'static str,
    fake: bool,
    modes: Vec<&'static str>,
    /// The mode names the UI shows but cannot enable.
    gated: Vec<&'static str>,
    backend: &'static str,
    brain: BrainStatus,
}

#[tauri::command]
fn boot(app: State<'_, Arc<App>>, locale: Option<String>) -> Boot {
    app.e2e_ui_ready.store(true, std::sync::atomic::Ordering::Release);
    // The webview's navigator.language wins over the environment: Windows sets
    // no LANG, and the webview knows the OS display language.
    let lang = locale
        .filter(|l| !l.is_empty())
        .map(|l| Lang::from_locale(&l))
        .unwrap_or(app.lang);
    // A start can hold the brain for up to a minute; never block the UI on it.
    let brain = match app.brain.try_lock() {
        Ok(mut b) => b.status(),
        Err(_) => BrainStatus::Checking,
    };
    Boot {
        lang: lang.code(),
        fake: app.fake,
        modes: MODES.iter().map(|m| m.as_str()).collect(),
        // Drive is listed always; it is locked until the user allows it in Settings.
        gated: if app.settings.get().drive_consent {
            vec![]
        } else {
            vec!["drive"]
        },
        backend: if app.fake { "fake" } else { OsFactory.label() },
        brain,
    }
}

#[tauri::command]
fn ask(
    handle: AppHandle,
    app: State<'_, Arc<App>>,
    text: String,
    mode: String,
    app_name: Option<String>,
    previous: Option<u64>,
) -> Result<u64, AppError> {
    let s = app.settings.get();
    // Nothing is sent before the disclosure covers everyone who would receive data.
    if !s.consent_covered() {
        return Err(AppError {
            code: "consent",
            detail: None,
        });
    }
    if app.ptt.recording() {
        return Err(AppError {
            code: "busy",
            detail: None,
        });
    }
    // The Demo model never acts; this also keeps the talk key and the box alike.
    let mode = freefall_app_core::models::effective_mode(&s.provider, &mode).to_string();
    app.voice.stop();
    if mode == "drive" {
        hide(&handle, POPOVER);
    }
    let result = match previous {
        Some(id) => app.bridge.follow_up(&text, &mode, app_name.as_deref(), id),
        None => app.bridge.ask(&text, &mode, app_name.as_deref()),
    };
    if result.is_err() && mode == "drive" {
        show_popover(&handle);
    }
    result
}

/// Running apps for Private mode. Blocking OS calls: off the main thread.
#[tauri::command]
async fn list_apps(app: State<'_, Arc<App>>) -> Result<Vec<AppEntry>, AppError> {
    let bridge = app.bridge.clone();
    tauri::async_runtime::spawn_blocking(move || bridge.list_apps())
        .await
        .map_err(|_| AppError {
            code: "generic",
            detail: None,
        })?
}

/// The pill's answer. Only an open confirmation takes it.
#[tauri::command]
fn confirm_answer(app: State<'_, Arc<App>>, confirm_id: String, approved: bool) {
    app.bridge.answer_confirm(&confirm_id, approved);
}

#[tauri::command]
fn overlay_model(app: State<'_, Arc<App>>) -> OverlayModel {
    app.bridge.overlay()
}

#[tauri::command]
fn stop_task(app: State<'_, Arc<App>>, id: u64) -> bool {
    let stopped = app.bridge.stop(id);
    if stopped {
        app.voice.stop();
        app.ptt.abort_task(id);
    }
    stopped
}

#[tauri::command]
fn list_tasks(app: State<'_, Arc<App>>) -> Vec<TaskInfo> {
    app.bridge.tasks()
}

/// `retry` starts a brain when none answers; otherwise it only looks.
#[tauri::command]
async fn brain_status(app: State<'_, Arc<App>>, retry: bool) -> Result<BrainStatus, ()> {
    let app = app.inner().clone();
    tauri::async_runtime::spawn_blocking(move || ensure_brain(&app, retry))
        .await
        .map_err(|_| ())
}

/// Names only: whether each key is set. A stored key is never sent back.
#[tauri::command]
fn key_status(app: State<'_, Arc<App>>) -> Result<std::collections::BTreeMap<String, bool>, String> {
    app.keys.status()
}

#[tauri::command]
fn key_set(app: State<'_, Arc<App>>, name: String, value: String) -> Result<(), String> {
    app.keys.set(&name, &value)
}

#[tauri::command]
fn key_remove(app: State<'_, Arc<App>>, name: String) -> Result<(), String> {
    app.keys.remove(&name)
}

/// The app's resource folder (where a bundle puts `brain/`), set once at startup.
static RESOURCE_DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

pub(crate) fn resource_dir() -> Option<std::path::PathBuf> {
    RESOURCE_DIR.get().cloned()
}

fn ensure_brain(app: &App, start: bool) -> BrainStatus {
    let mut brain = app.brain.lock().unwrap();
    if !start {
        let status = brain.status();
        app.bridge.set_owner(brain.owner());
        return status;
    }
    let exe = std::env::current_exe().unwrap_or_default();
    let python = brain::find_python(&exe, resource_dir().as_deref(), &|k| std::env::var(k).ok());
    // Where the brain comes from, for a bug report (a path, never a key).
    eprintln!(
        "brain: python {} (resource folder {})",
        python
            .as_deref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "none".into()),
        resource_dir()
            .map(|d| d.display().to_string())
            .unwrap_or_else(|| "unknown".into())
    );
    let keys = app.keys.clone();
    let settings = app.settings.get();
    if !settings.auto_start_brain && !app.fake {
        return brain.status();
    }
    let extra = match settings.brain_args() {
        Ok(a) => a,
        Err(e) => return BrainStatus::Disconnected { detail: e },
    };
    let status = brain.ensure(python.as_deref(), || keys.brain_env(), &extra, brain::START_WAIT);
    // Sessions present this brain's owner proof; Drive needs it.
    app.bridge.set_owner(brain.owner());
    app.bridge.set_brain_url(brain.url());
    if let Some(note) = brain.moved_note() {
        eprintln!("brain: {note}");
    }
    status
}

fn show_popover(app: &AppHandle) {
    match app.get_webview_window(POPOVER) {
        Some(w) => {
            // Top centre of the primary monitor, like a launcher bar.
            if let Ok(Some(mon)) = w.primary_monitor() {
                let k = mon.scale_factor();
                let (p, size) = (mon.position(), mon.size());
                let x = p.x + (size.width as i32 - (BAR_WIDTH * k) as i32) / 2;
                let y = p.y + (size.height as f64 * 0.18) as i32;
                let _ = w.set_position(tauri::PhysicalPosition::new(x, y));
            }
            let shown = w.show();
            let _ = w.set_focus();
            let _ = w.emit("summon", ());
            eprintln!("popover: show -> {shown:?}, visible = {:?}", w.is_visible());
        }
        None => eprintln!(
            "popover: no window with label {POPOVER}; windows: {:?}",
            app.webview_windows().keys().collect::<Vec<_>>()
        ),
    }
}

pub(crate) fn toggle_popover(app: &AppHandle) {
    match app.get_webview_window(POPOVER) {
        Some(w) if w.is_visible().unwrap_or(false) => {
            if let Some(state) = app.try_state::<Arc<App>>() {
                state.ptt.cancel();
            }
            let _ = w.hide();
        }
        _ => {
            let just_hidden = BLUR_HIDDEN
                .lock()
                .unwrap()
                .is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(400));
            if !just_hidden {
                show_popover(app);
            }
        }
    }
}

/// Stop the brain this app started. If a start is still in progress the lock is
/// busy: the process is exiting anyway, and the brain exits by itself when its
/// stdin (held by this process) closes.
fn stop_brain(app: &AppHandle) {
    if let Some(state) = app.try_state::<Arc<App>>()
        && let Ok(mut brain) = state.brain.try_lock()
    {
        brain.shutdown();
    }
}

fn quit(app: &AppHandle) {
    stop_brain(app);
    app.exit(0);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let fake = args.iter().any(|a| a == "--fake");
    let e2e_guide = fake && cfg!(debug_assertions) && args.iter().any(|a| a == "--e2e-guide");
    let lang = Lang::from_env(&|k| std::env::var(k).ok());

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            boot,
            ask,
            stop_task,
            list_tasks,
            brain_status,
            key_status,
            key_set,
            key_remove,
            list_apps,
            confirm_answer,
            overlay_model,
            extra::settings_get,
            extra::settings_set,
            extra::accept_consent,
            extra::set_context,
            extra::ptt_press,
            extra::ptt_release,
            extra::speech_status,
            extra::speech_install,
            extra::speech_cancel,
            extra::speech_remove,
            extra::history_list,
            extra::history_clear,
            extra::notes,
            extra::update_check,
            extra::permissions_check,
            extra::chatgpt_check,
            extra::onboarding,
            extra::ollama_models,
            extra::fit_popover,
            extra::hide_popover,
            extra::list_mics,
            extra::codex_models,
            extra::mic_level
        ])
        .setup(move |tauri_app| {
            let handle = tauri_app.handle().clone();
            let url = std::env::var("FREEFALL_BRAIN_URL").unwrap_or_else(|_| DEFAULT_BRAIN_URL.to_string());
            let factory: Arc<dyn BackendFactory> = if fake {
                Arc::new(FakeFactory)
            } else {
                Arc::new(OsFactory)
            };
            // Settings and history live in the app's config folder; `--fake` keeps
            // everything in memory and touches no file and no credential store.
            if let Ok(dir) = tauri_app.path().resource_dir() {
                let _ = RESOURCE_DIR.set(dir);
            }
            let config_dir = tauri_app.path().app_config_dir().ok();
            let (settings, history) = match (&config_dir, fake) {
                (Some(dir), false) => (SettingsStore::open(dir), History::open(dir)),
                _ => (SettingsStore::memory(), History::memory()),
            };
            let (microphone, speaker): (Box<dyn mic::Microphone>, Box<dyn speech::Speaker>) = if fake {
                (
                    Box::new(mic::ToneMic::default()),
                    Box::new(speech::FakeSpeaker::default()),
                )
            } else {
                (mic::system_mic(), speech::system_speaker())
            };
            let mic_label = microphone.label();
            let voice = Arc::new(Voice::new(speaker));
            let bridge = Bridge::new(
                BridgeConfig {
                    brain_url: url.clone(),
                    seconds: TASK_SECONDS,
                },
                factory,
                Arc::new(Sink {
                    app: handle.clone(),
                    settings: settings.clone(),
                    history: history.clone(),
                    voice: voice.clone(),
                }),
            );
            let state = Arc::new(App {
                lang,
                fake,
                brain: Mutex::new(BrainManager::new(&url)?),
                ptt: Arc::new(Ptt::new(bridge.clone(), microphone)),
                bridge,
                keys: if fake { KeyStore::memory() } else { KeyStore::os() },
                settings,
                history,
                voice,
                mic_label,
                context: Mutex::new(("dry-run".into(), None)),
                hotkey: Mutex::new(HotkeySupport::Global),
                cancel_install: Mutex::new(None),
                flow: Mutex::new(None),
                e2e_guide,
                e2e_ui_ready: AtomicBool::new(false),
            });
            state.ptt.set_device(&state.settings.get().mic_device);
            tauri_app.manage(state.clone());
            // The windows are `"create": false` in tauri.conf.json and built only
            // now: a page that loads before `manage` gets "state not managed" from
            // its first command (`boot`), which WebView2 on Windows hits.
            for config in tauri_app.config().app.windows.clone() {
                tauri::WebviewWindowBuilder::from_config(&handle, &config)?.build()?;
            }
            state.bridge.set_drive_consent(state.settings.get().drive_consent);
            extra::register_talk(&handle, &state);

            let open = MenuItem::with_id(&handle, "open", i18n::t(lang, "tray.open"), true, None::<&str>)?;
            let quit_item = MenuItem::with_id(&handle, "quit", i18n::t(lang, "tray.quit"), true, None::<&str>)?;
            let menu = Menu::with_items(&handle, &[&open, &quit_item])?;
            let mut tray = TrayIconBuilder::new()
                .tooltip(i18n::t(lang, "tray.tooltip"))
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "open" => show_popover(app),
                    "quit" => quit(app),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        toggle_popover(tray.app_handle());
                    }
                });
            if let Some(icon) = tauri_app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(&handle)?;

            // The popover hides when it loses focus or is closed; only Quit exits.
            if let Some(w) = tauri_app.get_webview_window(POPOVER) {
                let hide = w.clone();
                let blur_handle = handle.clone();
                w.on_window_event(move |e| match e {
                    WindowEvent::Focused(false) => {
                        // The first-run guide stays open while it is being used, and the
                        // bar stays while the microphone records (its stop button is there).
                        let (onboarded, recording) = blur_handle
                            .try_state::<Arc<App>>()
                            .map(|a| (a.settings.get().onboarded, a.ptt.recording()))
                            .unwrap_or((true, false));
                        // FREEFALL_KEEP_POPOVER=1 keeps it open for screenshots and tests.
                        if onboarded && !recording && std::env::var_os("FREEFALL_KEEP_POPOVER").is_none() {
                            *BLUR_HIDDEN.lock().unwrap() = Some(std::time::Instant::now());
                            let _ = hide.hide();
                        }
                    }
                    WindowEvent::CloseRequested { api, .. } => {
                        api.prevent_close();
                        if let Some(state) = blur_handle.try_state::<Arc<App>>() {
                            state.ptt.cancel();
                        }
                        let _ = hide.hide();
                    }
                    _ => {}
                });
            }

            // The overlay and the pill are hidden, never closed; the overlay takes no input.
            for label in [OVERLAY, PILL] {
                if let Some(w) = tauri_app.get_webview_window(label) {
                    let hide = w.clone();
                    w.on_window_event(move |e| {
                        if let WindowEvent::CloseRequested { api, .. } = e {
                            api.prevent_close();
                            let _ = hide.hide();
                        }
                    });
                }
            }
            // Start the brain in the background; the UI shows "checking" until then.
            let bg = state.clone();
            let notify = handle.clone();
            std::thread::spawn(move || {
                let status = ensure_brain(&bg, true);
                let _ = notify.emit_to(POPOVER, "brain-status", status);
                if bg.e2e_guide {
                    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
                    while !bg.e2e_ui_ready.load(std::sync::atomic::Ordering::Acquire) && std::time::Instant::now() < end
                    {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    if bg.e2e_ui_ready.load(std::sync::atomic::Ordering::Acquire) {
                        let _ = bg.bridge.ask("show me a dry run", "guide", None);
                    }
                }
            });
            if cfg!(debug_assertions) || fake {
                show_popover(&handle);
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building the Freefall app");

    app.run(|handle, event| {
        // No window is "the app": closing the popover keeps the tray item.
        if let RunEvent::ExitRequested { api, code, .. } = &event
            && code.is_none()
        {
            api.prevent_exit();
        }
        if let RunEvent::Exit = event {
            stop_brain(handle);
        }
    });
}
