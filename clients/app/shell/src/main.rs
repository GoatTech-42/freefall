#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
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

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use freefall_app_core::brain::{self, BrainManager, BrainStatus};
use freefall_app_core::bridge::{AppError, Bridge, BridgeConfig, EventSink, MODES, TASK_SECONDS, TaskInfo, TaskState};
use freefall_app_core::history::History;
use freefall_app_core::hotkey::{HotkeySupport, Recorder};
use freefall_app_core::i18n::{self, Lang};
use freefall_app_core::keys::KeyStore;
use freefall_app_core::log::{self, Log};
use freefall_app_core::memory::Memory;
use freefall_app_core::mic;
use freefall_app_core::mic_check::MicCheck;
use freefall_app_core::onboarding::Flow;
use freefall_app_core::os::AppEntry;
use freefall_app_core::os::{self, BackendFactory, FakeFactory, OsFactory};
use freefall_app_core::overlay::OverlayModel;
use freefall_app_core::settings::{Settings, SettingsStore, Speech, UNREAD_COPY};
use freefall_app_core::speech::{self, Voice};
use freefall_app_core::stop::{self, Stops};
use freefall_app_core::voice::Ptt;
use freefall_client_core::protocol::DEFAULT_BRAIN_URL;
use freefall_client_core::ui::CompanionState;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WindowEvent};

const POPOVER: &str = "popover";
const OVERLAY: &str = "overlay";
const PILL: &str = "pill";
/// Logical width of the confirm pill window.
const PILL_WIDTH: f64 = 460.0;
/// How long a finished task's companion and drawings stay before the overlay hides.
const LINGER: std::time::Duration = std::time::Duration::from_secs(6);

pub(crate) struct App {
    lang: Lang,
    pub(crate) fake: bool,
    brain: Mutex<BrainManager>,
    bridge: Bridge,
    keys: KeyStore,
    pub(crate) settings: SettingsStore,
    pub(crate) history: History,
    pub(crate) log: Log,
    pub(crate) ptt: Arc<Ptt>,
    /// The microphone test and level of Settings, Voice.
    pub(crate) mic_check: Arc<MicCheck>,
    pub(crate) voice: Arc<Voice>,
    pub(crate) mic_label: &'static str,
    /// The popover's mode and app, for the talk key.
    pub(crate) context: Mutex<(String, Option<String>)>,
    pub(crate) hotkey: Mutex<HotkeySupport>,
    /// Why an extra shortcut ("open", "stop") does not work now.
    pub(crate) shortcut_errors: Mutex<BTreeMap<&'static str, String>>,
    pub(crate) cancel_install: Mutex<Option<Arc<AtomicBool>>>,
    pub(crate) flow: Mutex<Option<Flow>>,
    /// Brain starts and restarts asked for and not finished yet.
    starting: AtomicUsize,
    /// The brain in use is one the user started: it has its own keys.
    foreign_brain: AtomicBool,
    stops: Stops,
    /// Requests that wait for the brain: Stop drops them too.
    waiting: AtomicUsize,
    /// A new shortcut is being recorded in Settings.
    pub(crate) recorder: Recorder,
    /// One registration of the shortcuts at a time.
    pub(crate) registering: Mutex<()>,
    /// One settings change at a time: each one reads, merges and writes.
    pub(crate) changing: Mutex<()>,
    /// A task runs: Freefall's windows are out of every screen capture.
    unseen: AtomicBool,
    /// Stop in the tray menu, usable only while there is something to stop.
    stop_item: OnceLock<MenuItem<tauri::Wry>>,
    /// The confirm pill is open, and the window it took the keyboard from.
    pill: Mutex<Option<Option<isize>>>,
    /// When the popover last lost the focus (a click on the tray icon takes it).
    blurred: Mutex<Option<std::time::Instant>>,
}

/// Counts one start of the brain until it is dropped, a panic included: a
/// count that never falls would hold every request back.
struct Starting(Arc<App>);

impl Starting {
    fn new(app: &Arc<App>) -> Self {
        app.starting.fetch_add(1, Ordering::SeqCst);
        Starting(app.clone())
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        self.0.starting.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A request that waits for the brain, until this is dropped.
struct Waiting(AppHandle);

impl Waiting {
    fn new(handle: &AppHandle) -> Self {
        handle.state::<Arc<App>>().waiting.fetch_add(1, Ordering::SeqCst);
        stop_offered(handle);
        Waiting(handle.clone())
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.state::<Arc<App>>().waiting.fetch_sub(1, Ordering::SeqCst);
        stop_offered(&self.0);
    }
}

/// Stop is there for a waiting request and for a running task: in the tray
/// menu, and its shortcut even while another one is recorded.
fn stop_offered(app: &AppHandle) {
    let state = app.state::<Arc<App>>();
    if state.recorder.on() {
        // Registering waits for the main thread, which may be this one.
        let (handle, state) = (app.clone(), state.inner().clone());
        std::thread::spawn(move || extra::register_talk(&handle, &state));
    }
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let state = handle.state::<Arc<App>>();
        if let Some(stop) = state.stop_item.get() {
            let _ = stop.set_enabled(state.stoppable());
        }
    });
}

impl App {
    /// Something runs, or waits for the brain.
    pub(crate) fn stoppable(&self) -> bool {
        self.unseen.load(Ordering::SeqCst) || self.waiting.load(Ordering::SeqCst) > 0
    }

    /// The chosen model has what it needs: its key (saved here, or in the
    /// environment the brain inherits), or it needs none. A brain the user
    /// started brings its own keys, so nothing here can say it has none.
    pub(crate) fn model_ready(&self) -> bool {
        let s = self.settings.get();
        let Some(account) = freefall_app_core::models::provider(&s.provider).and_then(|p| p.key_account) else {
            return true;
        };
        self.own_brain()
            || (!s.auto_start_brain && !self.fake)
            // A store that cannot be read is not a missing key; the brain's start says what is wrong.
            || self.keys.has(account).unwrap_or(true)
            || std::env::var_os(account).is_some_and(|v| !v.is_empty())
    }

    /// The brain in use was started by the user, with its own model and keys.
    pub(crate) fn own_brain(&self) -> bool {
        self.foreign_brain.load(Ordering::SeqCst)
    }

    /// Who would turn speech into text now.
    pub(crate) fn speech(&self) -> Speech {
        let s = self.settings.get();
        // A brain or a configuration of the user's own may name another service.
        let named = std::env::var_os("FREEFALL_STT").is_some()
            || std::env::home_dir()
                .and_then(|h| std::fs::read_to_string(h.join(".config/freefall/config.toml")).ok())
                .is_some_and(|t| t.contains("stt"));
        if self.fake || (!s.voice_local() && (named || self.own_brain() || !s.auto_start_brain)) {
            return Speech::Unknown;
        }
        s.speech(&|k| self.keys.has(k).unwrap_or(false) || std::env::var_os(k).is_some_and(|v| !v.is_empty()))
    }

    /// Where the chosen model's key is; None when it needs none.
    pub(crate) fn key_state(&self) -> Option<&'static str> {
        let account = freefall_app_core::models::provider(&self.settings.get().provider)?.key_account?;
        Some(match self.keys.has(account) {
            Ok(true) => "saved",
            _ if std::env::var_os(account).is_some_and(|v| !v.is_empty()) => "environment",
            Ok(false) => "missing",
            Err(_) => "unreadable",
        })
    }

    /// A stable code when this request cannot start now, else None.
    pub(crate) fn refusal(&self, mode: &str, app: Option<&str>) -> Option<AppError> {
        freefall_app_core::ready::refusal(&self.settings.get(), self.model_ready(), mode, app)
            .map(|code| AppError { code, detail: None })
    }

    pub(crate) fn brain_starting(&self) -> bool {
        self.starting.load(Ordering::SeqCst) > 0
    }
}

/// This failure means nothing answered at the brain's address.
fn lost_brain(error: &str) -> bool {
    ["cannot reach the brain", "brain closed the session"]
        .iter()
        .any(|x| error.contains(x))
}

/// Memory follows its switch, and keeps nothing before setup is over.
pub(crate) fn sync_memory(bridge: &Bridge, s: &Settings) {
    bridge.memory().set_on(s.memory_on && s.onboarded);
}

struct Sink {
    app: AppHandle,
    settings: SettingsStore,
    history: History,
    voice: Arc<Voice>,
    log: Log,
}

impl EventSink for Sink {
    fn task_changed(&self, task: &TaskInfo) {
        // Before the first picture is taken, and off again however the task ends.
        if task_runs(&self.app, task.state == TaskState::Running) {
            let why = task.error.as_deref().map(|e| format!(": {}", log::kind(e)));
            self.log.line(&format!(
                "task {} ({}): {:?}{}",
                task.id,
                task.mode,
                task.state,
                why.unwrap_or_default()
            ));
        }
        self.history.record(task);
        let _ = self.app.emit_to(POPOVER, "task-changed", task);
        if task.state == TaskState::Failed && task.error.as_deref().is_some_and(lost_brain) {
            // "Run this again" has to find a brain: look for it, and start it if this app may.
            if let Some(app) = self.app.try_state::<Arc<App>>() {
                start_brain(&self.app, &app, false);
            }
        }
    }

    fn said(&self, text: &str) {
        let s = self.settings.get();
        if let Err(e) = self.voice.said(s.voice_on, s.voice_rate, text) {
            self.log.line(&format!("spoken reply: {e}"));
        }
    }

    fn speech_stop(&self) {
        self.voice.stop();
    }

    fn step_aside(&self) -> Result<(), String> {
        let handle = self.app.clone();
        let left = on_main(&self.app, move || {
            // First the other app, then the window: only the program in front may choose who follows it.
            let left = os::give_front_back(None);
            hide(&handle, POPOVER);
            left
        });
        if left == Some(true) {
            Ok(())
        } else {
            Err("Freefall's own window stayed in front, so nothing was typed or clicked".into())
        }
    }

    fn overlay_changed(&self, m: &OverlayModel) {
        for label in [OVERLAY, PILL, POPOVER] {
            let _ = self.app.emit_to(label, "overlay-model", m);
        }
        apply_overlay_windows(&self.app, m);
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

/// A task began or ended. While one runs the tray menu can stop it, and
/// Freefall's own windows stay out of the picture the model
/// gets. Only then: the user can record and capture them at any other time.
/// Windows keeps them out of every other program's capture too, until the end.
/// False: that was known already.
fn task_runs(app: &AppHandle, running: bool) -> bool {
    let state = app.state::<Arc<App>>();
    if state.unseen.swap(running, Ordering::SeqCst) == running {
        return false;
    }
    stop_offered(app);
    let handle = app.clone();
    on_main(app, move || {
        for label in [POPOVER, OVERLAY, PILL] {
            if let Some(w) = handle.get_webview_window(label) {
                let _ = w.set_content_protected(running);
            }
        }
    });
    true
}

/// Run `f` on the main thread, where window changes are done when it returns.
/// None: the app is closing, or did not get to it in time.
fn on_main<T: Send + 'static>(app: &AppHandle, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    app.run_on_main_thread(move || {
        let _ = tx.send(f());
    })
    .ok()?;
    rx.recv_timeout(std::time::Duration::from_secs(3)).ok()
}

/// Close the confirm pill and give the keyboard back to the window it took it
/// from. On the main thread.
fn close_pill(app: &AppHandle) {
    let from = app.state::<Arc<App>>().pill.lock().unwrap().take();
    match (from, app.get_webview_window(POPOVER)) {
        (Some(Some(window)), _) => {
            os::give_front_back(Some(window));
        }
        // The question came while the user was in Freefall's own window.
        (Some(None), Some(w)) if w.is_visible().unwrap_or(false) => {
            let _ = w.set_focus();
        }
        _ => {}
    }
    hide(app, PILL);
}

fn hide(app: &AppHandle, label: &str) {
    if let Some(w) = app.get_webview_window(label) {
        let _ = w.hide();
    }
}

/// Show the overlay while there is something to show (click-through, over the
/// primary monitor) and the confirm pill while a confirmation is open.
fn apply_overlay_windows(app: &AppHandle, m: &OverlayModel) {
    if let Some(w) = app.get_webview_window(OVERLAY) {
        if m.state == CompanionState::Idle && m.drawings.is_empty() {
            let _ = w.hide();
        } else {
            // Over the display the task shares: a drawing belongs to its place there.
            let at = app.state::<Arc<App>>().bridge.drawn_at();
            let shared = at.and_then(|[x, y]| {
                let there = |m: &tauri::Monitor| (m.position().x, m.position().y) == (x as i32, y as i32);
                w.available_monitors().ok()?.into_iter().find(there)
            });
            if let Some(mon) = shared.or_else(|| w.primary_monitor().ok().flatten()) {
                let _ = w.set_position(*mon.position());
                let _ = w.set_size(*mon.size());
            }
            // Show first: on Linux the input region can only be set on a window
            // that exists on screen (tao panics on a hidden one). The overlay
            // never takes a click or focus; it only draws.
            let _ = w.show();
            let _ = w.set_ignore_cursor_events(true);
        }
    }
    if let Some(w) = app.get_webview_window(PILL) {
        if let Some(confirm) = &m.confirm {
            let opens = {
                let state = app.state::<Arc<App>>();
                let mut pill = state.pill.lock().unwrap();
                let opens = pill.is_none();
                pill.get_or_insert_with(os::other_in_front);
                opens
            };
            // Bottom centre of the primary monitor.
            let height = confirm.height();
            let _ = w.set_size(tauri::LogicalSize::new(PILL_WIDTH, height));
            if let Ok(Some(mon)) = w.primary_monitor() {
                let k = mon.scale_factor();
                let (pw, ph) = ((PILL_WIDTH * k) as i32, (height * k) as i32);
                let p = mon.position();
                let x = p.x + (mon.size().width as i32 - pw) / 2;
                let y = p.y + mon.size().height as i32 - ph - (60.0 * k) as i32;
                let _ = w.set_position(tauri::PhysicalPosition::new(x, y));
            }
            let _ = w.show();
            // Once per question: a later change must not take the keyboard from the user again.
            if opens {
                let _ = w.set_focus();
            }
        } else {
            let handle = app.clone();
            on_main(app, move || close_pill(&handle));
        }
    }
}

#[derive(serde::Serialize)]
struct Boot {
    /// A task of this run is `<run>-<id>` in History.
    run: u64,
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
        run: app.history.run(),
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

/// Longest a request waits for a brain that is starting (a little over its own limit).
const ASK_WAIT: std::time::Duration = std::time::Duration::from_secs(75);

#[tauri::command]
async fn ask(
    handle: AppHandle,
    app: State<'_, Arc<App>>,
    text: String,
    mode: String,
    app_name: Option<String>,
) -> Result<u64, AppError> {
    let app = app.inner().clone();
    let since = app.stops.count();
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(e) = app.refusal(&mode, app_name.as_deref()) {
            return Err(e);
        }
        // A saved key or a new model restarts the brain: the request waits for it instead of failing.
        let starting = || app.brain_starting() && !app.bridge.busy();
        let _waiting = starting().then(|| Waiting::new(&handle));
        app.stops.hold(since, &starting, ASK_WAIT)?;
        // Read again: the settings may have changed while it waited.
        if let Some(e) = app.refusal(&mode, app_name.as_deref()) {
            return Err(e);
        }
        // The Demo model never acts; this also keeps the talk key and the box alike.
        let mode = freefall_app_core::models::effective_mode(&app.settings.get().provider, &mode).to_string();
        app.voice.stop();
        app.stops.start(since, &app.bridge, &text, &mode, app_name.as_deref())
    })
    .await
    .map_err(|_| AppError {
        code: "generic",
        detail: None,
    })?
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
fn confirm_answer(handle: AppHandle, app: State<'_, Arc<App>>, confirm_id: String, approved: bool) {
    // The user's app has the keyboard again before the answer lets anything go on.
    close_pill(&handle);
    app.bridge.answer_confirm(&confirm_id, approved);
}

#[tauri::command]
fn overlay_model(app: State<'_, Arc<App>>) -> OverlayModel {
    app.bridge.overlay()
}

#[tauri::command]
fn stop_task(app: State<'_, Arc<App>>, id: u64) -> bool {
    let ran = app.bridge.stop(id);
    stop::quiet(&app.voice, &app.ptt, Some(id));
    ran
}

/// The same stop for whatever runs or waits now, from outside the window.
pub(crate) fn stop_now(handle: &AppHandle) {
    let app = handle.state::<Arc<App>>();
    app.stops.everything(&app.bridge, &app.voice, &app.ptt);
}

/// Stop pressed while the request still waits for the brain (it has no id yet).
#[tauri::command]
fn ask_cancel(app: State<'_, Arc<App>>) {
    app.stops.waiting();
}

#[tauri::command]
fn list_tasks(app: State<'_, Arc<App>>) -> Vec<TaskInfo> {
    app.bridge.tasks()
}

/// `retry` starts a brain when none answers; otherwise it only looks.
#[tauri::command]
async fn brain_status(app: State<'_, Arc<App>>, retry: bool) -> Result<BrainStatus, ()> {
    let app = app.inner().clone();
    let starting = retry.then(|| Starting::new(&app));
    tauri::async_runtime::spawn_blocking(move || {
        let _starting = starting;
        ensure_brain(&app, retry)
    })
    .await
    .map_err(|_| ())
}

// The credential store may wait for the user to unlock it, so no command that
// reads it runs on the main thread: `(async)` moves it off.

/// Names only: whether each key is set. A stored key is never sent back.
#[tauri::command(async)]
fn key_status(app: State<'_, Arc<App>>) -> Result<std::collections::BTreeMap<String, bool>, String> {
    app.keys.status()
}

#[tauri::command(async)]
fn key_set(handle: AppHandle, app: State<'_, Arc<App>>, name: String, value: String) -> Result<(), String> {
    app.keys.set(&name, &value)?;
    // The brain reads its keys once, at start.
    restart_brain(&handle, &app);
    Ok(())
}

#[tauri::command(async)]
fn key_remove(handle: AppHandle, app: State<'_, Arc<App>>, name: String) -> Result<(), String> {
    app.keys.remove(&name)?;
    restart_brain(&handle, &app);
    Ok(())
}

/// Hide the popover to the tray (its own close button). Only Quit exits.
#[tauri::command]
fn hide_window(handle: AppHandle) {
    hide(&handle, POPOVER);
}

/// Open the page where this provider makes keys. The address is Rust's own; the UI sends the id.
#[tauri::command]
fn open_key_page(provider: String) -> Result<(), String> {
    let page = freefall_app_core::models::provider(&provider)
        .and_then(|p| p.key_page)
        .ok_or("this provider has no key page")?;
    freefall_app_core::os::open_page(page)
}

/// The app's resource folder (where a bundle puts `brain/`), set once at startup.
static RESOURCE_DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

pub(crate) fn resource_dir() -> Option<std::path::PathBuf> {
    RESOURCE_DIR.get().cloned()
}

/// Stop the brain this app started and start it again with the keys and
/// settings of now, in the background. Requests wait for it (`ask`); a task
/// that runs now ends first, on the brain it started with.
pub(crate) fn restart_brain(handle: &AppHandle, app: &Arc<App>) {
    start_brain(handle, app, true);
}

fn start_brain(handle: &AppHandle, app: &Arc<App>, again: bool) {
    let starting = Starting::new(app);
    let _ = handle.emit_to(POPOVER, "brain-status", BrainStatus::Checking);
    let (handle, app) = (handle.clone(), app.clone());
    std::thread::spawn(move || {
        while app.bridge.busy() {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if again {
            app.brain.lock().unwrap().shutdown();
        }
        let status = ensure_brain(&app, true);
        drop(starting);
        // A newer restart reports for this one.
        if !app.brain_starting() {
            let _ = handle.emit_to(POPOVER, "brain-status", status);
        }
    });
}

fn ensure_brain(app: &App, start: bool) -> BrainStatus {
    let status = ensure_brain_now(app, start);
    app.foreign_brain
        .store(matches!(status, BrainStatus::Connected), Ordering::SeqCst);
    status
}

fn ensure_brain_now(app: &App, start: bool) -> BrainStatus {
    let mut brain = app.brain.lock().unwrap();
    if !start {
        let status = brain.status();
        app.bridge.set_owner(brain.owner());
        app.mic_check.brain(brain.owner());
        return status;
    }
    let exe = std::env::current_exe().unwrap_or_default();
    let python = brain::find_python(&exe, resource_dir().as_deref(), &|k| std::env::var(k).ok());
    // Where the brain comes from, for a bug report (a path, never a key).
    app.log.line(&format!(
        "brain: python {} (resource folder {})",
        python
            .as_deref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "none".into()),
        resource_dir()
            .map(|d| d.display().to_string())
            .unwrap_or_else(|| "unknown".into())
    ));
    let keys = app.keys.clone();
    let settings = app.settings.get();
    if !settings.auto_start_brain && !app.fake {
        return brain.status();
    }
    let extra = match settings.brain_args() {
        Ok(a) => a,
        Err(e) => return BrainStatus::Disconnected { detail: e },
    };
    let env = || keys.brain_env(settings.own_server());
    let status = brain.ensure(python.as_deref(), env, &extra, brain::START_WAIT);
    // Sessions present this brain's owner proof; Drive needs it.
    app.bridge.set_owner(brain.owner());
    app.bridge.set_brain_url(brain.url());
    app.bridge.set_server(settings.own_server());
    app.mic_check.brain(brain.owner());
    app.mic_check.brain_at(brain.url(), settings.own_server());
    if let Some(note) = brain.moved_note() {
        app.log.line(&format!("brain: {note}"));
    }
    status
}

/// Windows users expect a window they can find again: in the taskbar, movable,
/// resizable, not on top of everything and not gone at the next click elsewhere.
#[cfg(windows)]
fn normal_window(w: &tauri::WebviewWindow) {
    let _ = w.set_always_on_top(false);
    let _ = w.set_skip_taskbar(false);
    let _ = w.set_resizable(true);
    let _ = w.set_min_size(Some(tauri::LogicalSize::new(440.0, 480.0)));
    // A small or strongly scaled screen: keep the footer above the taskbar.
    if let (Ok(Some(mon)), Ok(size)) = (w.primary_monitor(), w.outer_size()) {
        let area = mon.work_area();
        if size.height > area.size.height {
            let _ = w.set_size(tauri::PhysicalSize::new(size.width, area.size.height));
            let _ = w.set_position(tauri::PhysicalPosition::new(
                area.position.x + (area.size.width as i32 - size.width as i32) / 2,
                area.position.y,
            ));
        }
    }
}

pub(crate) fn show_popover(app: &AppHandle) {
    // A second start can ask for the window before this one has its state.
    let log = app.try_state::<Arc<App>>().map(|a| a.log.clone()).unwrap_or_default();
    match app.get_webview_window(POPOVER) {
        Some(w) => {
            let _ = w.unminimize();
            let shown = w.show();
            let _ = w.set_focus();
            if shown.is_err() || !w.is_visible().unwrap_or(true) {
                log.line(&format!("the window did not show: {shown:?}"));
            }
        }
        None => log.line("there is no window to show"),
    }
}

/// On Windows the popover is a normal window that may lie behind others: the
/// tray icon hides it only when it was in front (the click just took its focus).
fn was_in_front(app: &AppHandle) -> bool {
    !cfg!(windows)
        || app.try_state::<Arc<App>>().is_some_and(|a| {
            let blurred = *a.blurred.lock().unwrap();
            blurred.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(500))
        })
}

fn toggle_popover(app: &AppHandle) {
    match app.get_webview_window(POPOVER) {
        Some(w)
            if w.is_visible().unwrap_or(false)
                && !w.is_minimized().unwrap_or(false)
                && (w.is_focused().unwrap_or(false) || was_in_front(app)) =>
        {
            let _ = w.hide();
        }
        _ => show_popover(app),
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
    let fake = std::env::args().any(|a| a == "--fake");
    let lang = Lang::from_env(&|k| std::env::var(k).ok());

    let builder = tauri::Builder::default();
    // First of all plugins: a second launch must exit before it adds a tray icon or takes the talk key.
    #[cfg(windows)]
    let builder = if fake {
        builder
    } else {
        builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| show_popover(app)))
    };
    let app = builder
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            boot,
            ask,
            stop_task,
            ask_cancel,
            list_tasks,
            brain_status,
            key_status,
            key_set,
            key_remove,
            extra::key_check,
            open_key_page,
            hide_window,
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
            extra::memory_list,
            extra::memory_clear,
            extra::notes,
            extra::update_check,
            extra::permissions_check,
            extra::chatgpt_check,
            extra::open_logs,
            extra::mic_list,
            extra::mic_level,
            extra::mic_test_begin,
            extra::mic_test_end,
            extra::open_mic_settings,
            extra::provider_models,
            extra::server_set,
            extra::history_remove,
            extra::list_displays,
            extra::shortcut_recording,
            extra::onboarding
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
            let log = match tauri_app.path().app_local_data_dir() {
                Ok(dir) if !fake => Log::open(&dir.join("logs")),
                _ => Log::default(),
            };
            log.line(&format!("Freefall {} starts", env!("CARGO_PKG_VERSION")));
            if !settings.lost().is_empty() {
                log.line(&format!(
                    "settings: could not use {}; the file as it was is {UNREAD_COPY}",
                    settings.lost().join(", ")
                ));
            }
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
                    log: log.clone(),
                }),
            );
            let bridge = bridge.with_memory(if fake {
                Memory::in_memory()
            } else {
                Memory::open_default()
            });
            sync_memory(&bridge, &settings.get());
            let ptt = Ptt::new(bridge.clone(), microphone);
            let another = || -> Box<dyn mic::Microphone> {
                if fake {
                    Box::new(mic::ToneMic::default())
                } else {
                    mic::system_mic()
                }
            };
            let mic_check = MicCheck::new(
                BridgeConfig {
                    brain_url: url.clone(),
                    seconds: TASK_SECONDS,
                },
                fake,
                another(),
                another(),
            );
            system::show_theme(&handle, &settings.get());
            let device = settings.get().microphone;
            ptt.choose(&device);
            mic_check.choose(&device);
            let state = Arc::new(App {
                lang,
                fake,
                brain: Mutex::new(BrainManager::new(&url)?.with_log(log.clone())),
                ptt: Arc::new(ptt),
                mic_check: Arc::new(mic_check),
                bridge,
                keys: if fake { KeyStore::memory() } else { KeyStore::os() },
                settings,
                history,
                log,
                voice,
                mic_label,
                context: Mutex::new(("dry-run".into(), None)),
                hotkey: Mutex::new(HotkeySupport::Global),
                shortcut_errors: Mutex::default(),
                cancel_install: Mutex::new(None),
                flow: Mutex::new(None),
                starting: AtomicUsize::new(0),
                foreign_brain: AtomicBool::new(false),
                stops: Stops::default(),
                waiting: AtomicUsize::new(0),
                recorder: Recorder::default(),
                registering: Mutex::new(()),
                changing: Mutex::new(()),
                unseen: AtomicBool::new(false),
                stop_item: OnceLock::new(),
                pill: Mutex::new(None),
                blurred: Mutex::new(None),
            });
            tauri_app.manage(state.clone());
            // Only now the windows (`"create": false` in tauri.conf.json): a
            // window made before the state exists can load first, and every
            // question it asks at its start then fails.
            for config in tauri_app.config().app.windows.clone() {
                tauri::WebviewWindowBuilder::from_config(&handle, &config)?.build()?;
            }
            state.bridge.set_display(extra::some(&state.settings.get().display));
            state.bridge.hide_apps(&state.settings.get().hidden_apps);
            state.bridge.set_drive_consent(state.settings.get().drive_consent);
            extra::register_talk(&handle, &state);

            let open = MenuItem::with_id(&handle, "open", i18n::t(lang, "tray.open"), true, None::<&str>)?;
            let quit_item = MenuItem::with_id(&handle, "quit", i18n::t(lang, "tray.quit"), true, None::<&str>)?;
            let stop_item = MenuItem::with_id(&handle, "stop", i18n::t(lang, "tray.stop"), false, None::<&str>)?;
            let menu = Menu::with_items(&handle, &[&open, &stop_item, &quit_item])?;
            let _ = state.stop_item.set(stop_item);
            let mut tray = TrayIconBuilder::new()
                .tooltip(i18n::t(lang, "tray.tooltip"))
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "open" => show_popover(app),
                    "stop" => stop_now(app),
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

            // The popover hides when it is closed and, outside Windows, when it loses focus; only Quit exits.
            if let Some(w) = tauri_app.get_webview_window(POPOVER) {
                #[cfg(windows)]
                normal_window(&w);
                let hide = w.clone();
                let blur_handle = handle.clone();
                w.on_window_event(move |e| match e {
                    WindowEvent::Focused(false) if cfg!(windows) => {
                        extra::recording_over(&blur_handle);
                        if let Some(a) = blur_handle.try_state::<Arc<App>>() {
                            *a.blurred.lock().unwrap() = Some(std::time::Instant::now());
                        }
                    }
                    WindowEvent::Focused(false) => {
                        extra::recording_over(&blur_handle);
                        // The first-run guide stays open while it is being used.
                        let onboarded = blur_handle
                            .try_state::<Arc<App>>()
                            .map(|a| a.settings.get().onboarded)
                            .unwrap_or(true);
                        // FREEFALL_KEEP_POPOVER=1 keeps it open for screenshots and tests.
                        if onboarded && std::env::var_os("FREEFALL_KEEP_POPOVER").is_none() {
                            let _ = hide.hide();
                        }
                    }
                    WindowEvent::CloseRequested { api, .. } => {
                        api.prevent_close();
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
            let starting = Starting::new(&state);
            std::thread::spawn(move || {
                let status = ensure_brain(&bg, true);
                drop(starting);
                let _ = notify.emit_to(POPOVER, "brain-status", status);
            });
            // Open the popover on launch so starting from the Start menu or
            // app launcher shows the window immediately (closing it keeps the tray item).
            show_popover(&handle);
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
