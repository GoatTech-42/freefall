//! Settings, voice and speech-model commands of the shell. Every value the
//! webview sends is validated in `freefall-app-core` before it is stored or
//! reaches the brain's command line.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use freefall_app_core::brain;
use freefall_app_core::brain_cli::{BrainCli, InstallLine, KeyVerdict, SpeechStatus};
use freefall_app_core::bridge::AppError;
use freefall_app_core::hotkey::{self, HotkeySupport, Shortcut};
use freefall_app_core::keys::Secret;
use freefall_app_core::mic;
use freefall_app_core::models::{self, PROVIDERS, Provider};
use freefall_app_core::settings::{Settings, Speech};
use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

use crate::{App, POPOVER};

#[derive(Serialize)]
pub struct SettingsView {
    settings: Settings,
    recipients: Vec<String>,
    consent_covered: bool,
    /// The chosen model has its key, or needs none.
    model_ready: bool,
    /// saved, environment, missing or unreadable; None when the model needs no key.
    key_state: Option<&'static str>,
    /// The user runs the brain: this app's settings do not say who receives data.
    own_brain: bool,
    speech: Speech,
    hotkey: HotkeySupport,
    shortcut_errors: BTreeMap<&'static str, String>,
    /// The accelerator as the OS names it, for display.
    talk_display: String,
    layouts: usize,
    default_talk: &'static str,
    voice_local: bool,
    providers: &'static [Provider],
    speech_models: [&'static str; 4],
    stt_languages: [&'static str; 13],
    mic: &'static str,
    recording: bool,
    /// There is a log folder to open.
    logs: bool,
    /// A key is saved for the user's own server.
    server_key: bool,
    /// Not everything in the settings file could be used at the start.
    settings_lost: bool,
}

pub fn view(app: &App) -> SettingsView {
    let s = app.settings.get();
    let layouts = hotkey::layouts_now();
    SettingsView {
        recipients: s.recipients(),
        consent_covered: s.consent_covered(),
        model_ready: app.model_ready(),
        key_state: app.key_state(),
        own_brain: app.own_brain() && !app.fake,
        speech: app.speech(),
        hotkey: app.hotkey.lock().unwrap().clone(),
        shortcut_errors: app.shortcut_errors.lock().unwrap().clone(),
        talk_display: Shortcut::parse(&s.talk_shortcut)
            .map(|x| x.accelerator())
            .unwrap_or_default(),
        layouts,
        default_talk: hotkey::default_talk(layouts),
        voice_local: s.voice_local(),
        providers: PROVIDERS,
        speech_models: models::SPEECH_MODELS,
        stt_languages: models::STT_LANGUAGES,
        mic: app.mic_label,
        recording: app.ptt.recording(),
        logs: app.log.dir().is_some(),
        server_key: app.keys.has(models::SERVER_KEY).unwrap_or(false),
        settings_lost: !app.settings.lost().is_empty(),
        settings: s,
    }
}

#[tauri::command(async)]
pub fn settings_get(app: State<'_, Arc<App>>) -> SettingsView {
    view(&app)
}

/// Apply a partial change: only the keys of `Settings` are accepted, the rest
/// is refused, and the merged result is validated as a whole.
#[tauri::command(async)]
pub fn settings_set(handle: AppHandle, app: State<'_, Arc<App>>, patch: Value) -> Result<SettingsView, String> {
    let Value::Object(patch) = patch else {
        return Err("a settings change is an object".into());
    };
    let _one = app.changing.lock().unwrap();
    let before = app.settings.get();
    let mut current = serde_json::to_value(&before).map_err(|e| e.to_string())?;
    let obj = current.as_object_mut().ok_or("settings are an object")?;
    for (k, v) in patch {
        if !obj.contains_key(&k) {
            return Err(format!("unknown setting {k}"));
        }
        // Its key has to go first: only `server_set` changes the address.
        if k == "server_url" && v != before.server_url.as_str() {
            return Err("the address is changed on its own".into());
        }
        obj.insert(k, v);
    }
    let merged: Settings = serde_json::from_value(current).map_err(|e| format!("bad setting: {e}"))?;
    let after = app.settings.update(|s| *s = merged)?;
    apply_change(&handle, &app, &before, &after);
    Ok(view(&app))
}

/// Use the user's own server: its address, model and, when typed, its key.
#[tauri::command(async)]
pub fn server_set(
    handle: AppHandle,
    app: State<'_, Arc<App>>,
    url: String,
    model: String,
    key: String,
) -> Result<SettingsView, String> {
    let _one = app.changing.lock().unwrap();
    let before = app.settings.get();
    let after = app.settings.use_server(&app.keys, &url, &model, &key)?;
    if !key.trim().is_empty()
        && before.server_url == after.server_url
        && before.brain_args().ok() == after.brain_args().ok()
    {
        // Only the key is new; the brain reads it at its start.
        crate::restart_brain(&handle, &app);
    }
    apply_change(&handle, &app, &before, &after);
    Ok(view(&app))
}

/// "" is no choice.
pub fn some(value: &str) -> Option<&str> {
    Some(value).filter(|v| !v.is_empty())
}

#[tauri::command]
pub async fn list_displays(app: State<'_, Arc<App>>) -> Result<Vec<freefall_app_core::os::DisplayEntry>, AppError> {
    let bridge = app.bridge.clone();
    tauri::async_runtime::spawn_blocking(move || bridge.list_displays())
        .await
        .map_err(|_| AppError {
            code: "generic",
            detail: None,
        })?
}

/// Side effects of a settings change.
fn apply_change(handle: &AppHandle, app: &Arc<App>, before: &Settings, after: &Settings) {
    crate::sync_memory(&app.bridge, after);
    let shortcuts = |s: &Settings| [&s.talk_shortcut, &s.open_shortcut, &s.stop_shortcut].map(String::clone);
    if shortcuts(before) != shortcuts(after) {
        // The new one was recorded.
        app.recorder.end();
        register_talk(handle, app);
    }
    if !after.voice_on {
        app.voice.stop();
    }
    if before.microphone != after.microphone {
        app.ptt.choose(&after.microphone);
        app.mic_check.choose(&after.microphone);
    }
    if before.display != after.display {
        app.bridge.set_display(some(&after.display));
    }
    if before.hidden_apps != after.hidden_apps {
        app.bridge.hide_apps(&after.hidden_apps);
    }
    if before.drive_consent != after.drive_consent {
        // Revoking stops a Drive task at once.
        app.bridge.set_drive_consent(after.drive_consent);
    }
    if before.brain_args().ok() != after.brain_args().ok() || before.auto_start_brain != after.auto_start_brain {
        // The brain this app started restarts with the new model or speech settings.
        crate::restart_brain(handle, app);
    } else if after.own_server().is_some() && before.server_url != after.server_url {
        crate::restart_brain(handle, app);
    }
    crate::system::apply(handle, app, before, after);
}

/// The user accepted the disclosure for everyone who would receive data now.
#[tauri::command(async)]
pub fn accept_consent(app: State<'_, Arc<App>>) -> Result<SettingsView, String> {
    let recipients = app.settings.get().recipients();
    // The same answer the client core keeps for the command-line clients
    // (~/.freefall/client-consent.json), so the run's own consent step, which
    // checks the brain's live recipients, finds it. `--fake` keeps nothing.
    if !app.fake {
        let mut gate = freefall_client_core::consent::Gate::new(
            freefall_client_core::consent::default_path(),
            true,
            Box::new(|_, _| None),
        );
        gate.check(&recipients, &mut |_| {}, &mut || {})?;
    }
    app.settings.update(|s| {
        s.consent_given = true;
        s.consent_recipients = recipients;
    })?;
    Ok(view(&app))
}

/// The popover's current mode and app, for the talk key.
#[tauri::command]
pub fn set_context(app: State<'_, Arc<App>>, mode: String, app_name: Option<String>) {
    *app.context.lock().unwrap() = (mode, app_name.filter(|a| !a.trim().is_empty()));
}

fn check_ready(app: &App) -> Result<(String, Option<String>), AppError> {
    let (mode, private) = app.context.lock().unwrap().clone();
    can_hear(app, &mode, private.as_deref())?;
    let provider = app.settings.get().provider;
    Ok((models::effective_mode(&provider, &mode).to_string(), private))
}

/// Everything a spoken request needs before the microphone opens.
fn can_hear(app: &App, mode: &str, private: Option<&str>) -> Result<(), AppError> {
    if let Some(e) = app.refusal(mode, private) {
        return Err(e);
    }
    // Said before the user talks, not after.
    if app.speech() == Speech::Off {
        return Err(AppError {
            code: "no_speech",
            detail: None,
        });
    }
    // Speech cannot wait for a brain that is starting: say so before the user talks.
    if app.brain_starting() && !app.bridge.busy() {
        return Err(AppError {
            code: "starting",
            detail: None,
        });
    }
    Ok(())
}

/// Start talking (the popover's Talk button; the hotkey does the same).
#[tauri::command]
pub fn ptt_press(app: State<'_, Arc<App>>) -> Result<(), AppError> {
    press(&app)
}

#[tauri::command]
pub fn ptt_release(app: State<'_, Arc<App>>) {
    app.ptt.release();
}

pub fn press(app: &App) -> Result<(), AppError> {
    let (mode, private) = check_ready(app)?;
    // The talk key also ends anything being spoken, and a test of the microphone.
    app.voice.stop();
    app.mic_check.cancel();
    app.ptt.press(&mode, private.as_deref())
}

/// (Re)register the shortcuts of this session: those that count now
/// (`hotkey::live`). Wayland has no global ones; the state says so and the UI
/// offers the Talk button. Not on the main thread once the app runs: it waits for it.
pub fn register_talk(handle: &AppHandle, app: &Arc<App>) {
    let _one = app.registering.lock().unwrap();
    let support = hotkey::support(&|k| std::env::var(k).ok());
    let gs = handle.global_shortcut();
    let _ = gs.unregister_all();
    if support != HotkeySupport::Global {
        *app.hotkey.lock().unwrap() = support;
        return;
    }
    let live = hotkey::live(app.recorder.on(), app.stoppable());
    register_extra(handle, app, live);
    if !live.contains(&"talk") {
        return;
    }
    let text = app.settings.get().talk_shortcut;
    let Some(sc) = Shortcut::parse(&text) else {
        *app.hotkey.lock().unwrap() = HotkeySupport::Failed {
            detail: "unknown shortcut".into(),
        };
        return;
    };
    let state = app.clone();
    let result = gs.on_shortcut(sc.accelerator().as_str(), move |h, _s, event| {
        let app = state.clone();
        let shown = h.clone();
        // Never block the OS shortcut thread.
        std::thread::spawn(move || match event.state() {
            ShortcutState::Pressed => {
                if let Err(e) = press(&app) {
                    app.log.line(&format!("talk key: {}", e.code));
                    // Nobody may be looking at the window: say what is missing where it can be fixed.
                    if matches!(e.code, "no_key" | "consent" | "pick_app" | "no_speech") {
                        crate::show_popover(&shown);
                    }
                    let _ = shown.emit_to(POPOVER, "talk-refused", &e);
                }
            }
            ShortcutState::Released => app.ptt.release(),
        });
    });
    *app.hotkey.lock().unwrap() = match result {
        Ok(()) => HotkeySupport::Global,
        Err(e) => {
            app.log.line(&format!("the talk shortcut does not work: {e}"));
            HotkeySupport::Failed { detail: e.to_string() }
        }
    };
}

/// What a shortcut does.
type Pressed = fn(&AppHandle);

/// The shortcuts that show the window and that stop the task, when they are set.
fn register_extra(handle: &AppHandle, app: &Arc<App>, live: &[&str]) {
    let s = app.settings.get();
    let extra: [(&'static str, String, Pressed); 2] = [
        ("open", s.open_shortcut, crate::show_popover),
        ("stop", s.stop_shortcut, crate::stop_now),
    ];
    for (name, text, act) in extra {
        if !live.contains(&name) {
            continue;
        }
        app.shortcut_errors.lock().unwrap().remove(name);
        let Some(sc) = Shortcut::parse(&text) else { continue };
        let result = handle
            .global_shortcut()
            .on_shortcut(sc.accelerator().as_str(), move |h, _s, event| {
                if event.state() == ShortcutState::Pressed {
                    let h = h.clone();
                    // Never block the OS shortcut thread.
                    std::thread::spawn(move || act(&h));
                }
            });
        if let Err(e) = result {
            app.log.line(&format!("the {name} shortcut does not work: {e}"));
            app.shortcut_errors.lock().unwrap().insert(name, e.to_string());
        }
    }
}

/// Settings records a new shortcut (`on`, said again every second) or is done.
#[tauri::command(async)]
pub fn shortcut_recording(handle: AppHandle, app: State<'_, Arc<App>>, on: bool) {
    if !on {
        if app.recorder.end() {
            register_talk(&handle, &app);
        }
        return;
    }
    if !app.recorder.renew(Instant::now()) {
        return;
    }
    // Its release would not be heard any more.
    app.ptt.release();
    register_talk(&handle, &app);
    std::thread::spawn(move || {
        let app = handle.state::<Arc<App>>();
        let seen = || {
            handle
                .get_webview_window(POPOVER)
                .is_some_and(|w| w.is_visible().unwrap_or(false))
        };
        while app.recorder.on() {
            if (app.recorder.lapsed(Instant::now()) || !seen()) && app.recorder.end() {
                register_talk(&handle, &app);
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    });
}

/// The window is no longer in front, so nothing is recorded in it.
pub fn recording_over(handle: &AppHandle) {
    let handle = handle.clone();
    std::thread::spawn(move || {
        if let Some(app) = handle.try_state::<Arc<App>>()
            && app.recorder.end()
        {
            register_talk(&handle, &app);
        }
    });
}

fn cli(_app: &App) -> Result<BrainCli, String> {
    let exe = std::env::current_exe().unwrap_or_default();
    brain::find_python(&exe, crate::resource_dir().as_deref(), &|k| std::env::var(k).ok())
        .map(|p| BrainCli::new(&p))
        .ok_or_else(|| "no brain was found (set FREEFALL_BRAIN_PYTHON for a development brain)".to_string())
}

/// Ask the provider whether a key works, before it is saved. The key goes to
/// the brain's tool over stdin and from there only to that provider.
#[tauri::command]
pub async fn key_check(app: State<'_, Arc<App>>, name: String, value: String) -> Result<KeyVerdict, String> {
    let provider = PROVIDERS
        .iter()
        .find(|p| p.key_account == Some(name.as_str()))
        .ok_or("unknown key name")?;
    let key = Secret::new(value.trim());
    if app.fake {
        return Ok(KeyVerdict::Valid);
    }
    let app = app.inner().clone();
    tauri::async_runtime::spawn_blocking(move || cli(&app)?.key_check(provider.vendor, &key))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn speech_status(app: State<'_, Arc<App>>) -> Result<SpeechStatus, String> {
    let app = app.inner().clone();
    tauri::async_runtime::spawn_blocking(move || cli(&app)?.speech_status())
        .await
        .map_err(|e| e.to_string())?
}

#[derive(Serialize, Clone)]
struct SpeechProgress {
    model: String,
    #[serde(flatten)]
    line: InstallLine,
}

/// Download one model, reporting `speech-progress` events. One at a time.
#[tauri::command]
pub fn speech_install(handle: AppHandle, app: State<'_, Arc<App>>, model: String) -> Result<(), String> {
    if !models::SPEECH_MODELS.contains(&model.as_str()) {
        return Err("unknown speech model".into());
    }
    let cli = cli(&app)?;
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut slot = app.cancel_install.lock().unwrap();
        if slot.is_some() {
            return Err("a download is already running".into());
        }
        *slot = Some(cancel.clone());
    }
    let app = app.inner().clone();
    std::thread::spawn(move || {
        let emit = |line: InstallLine| {
            let _ = handle.emit_to(
                POPOVER,
                "speech-progress",
                SpeechProgress {
                    model: model.clone(),
                    line,
                },
            );
        };
        let result = cli.speech_install(&model, &cancel, &emit);
        if let Err(detail) = result {
            emit(InstallLine::Error { detail });
        }
        *app.cancel_install.lock().unwrap() = None;
    });
    Ok(())
}

#[tauri::command]
pub fn speech_cancel(app: State<'_, Arc<App>>) {
    if let Some(flag) = app.cancel_install.lock().unwrap().as_ref() {
        flag.store(true, Ordering::SeqCst);
    }
}

#[tauri::command]
pub async fn speech_remove(app: State<'_, Arc<App>>, model: String) -> Result<(), String> {
    let app = app.inner().clone();
    tauri::async_runtime::spawn_blocking(move || cli(&app)?.speech_remove(&model))
        .await
        .map_err(|e| e.to_string())?
}

// ---- History, app notes, update check, permissions, onboarding ----

use freefall_app_core::brain_cli::{NotesAction, NotesAnswer};
use freefall_app_core::chatgpt::SignIn;
use freefall_app_core::history::Entry;
use freefall_app_core::onboarding::{Facts, Flow};
use freefall_app_core::os;
use freefall_app_core::permissions::{self, Row};

#[tauri::command]
pub fn history_list(app: State<'_, Arc<App>>) -> Vec<Entry> {
    app.history.list()
}

#[tauri::command]
pub fn history_clear(app: State<'_, Arc<App>>) -> Result<(), String> {
    app.history.clear()
}

#[tauri::command]
pub fn memory_list(app: State<'_, Arc<App>>) -> freefall_app_core::memory::Contents {
    app.bridge.memory().contents()
}

#[tauri::command]
pub fn memory_clear(app: State<'_, Arc<App>>) -> Result<(), String> {
    app.bridge.memory().clear()
}

#[tauri::command(async)]
pub fn history_remove(app: State<'_, Arc<App>>, uid: String) -> Result<(), String> {
    app.history.remove(&uid)
}

/// Per-app notes are stored and checked by the brain; this runs its tool.
#[tauri::command]
pub async fn notes(
    app: State<'_, Arc<App>>,
    action: String,
    app_name: Option<String>,
    note: Option<String>,
) -> Result<NotesAnswer, String> {
    let app = app.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let cli = cli(&app)?;
        match (action.as_str(), app_name.as_deref(), note.as_deref()) {
            ("list", _, _) => cli.notes(NotesAction::List),
            ("add", Some(a), Some(n)) => cli.notes(NotesAction::Add { app: a, note: n }),
            ("remove", Some(a), _) => cli.notes(NotesAction::Remove { app: a }),
            _ => Err("bad notes request".into()),
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn update_check(app: State<'_, Arc<App>>) -> Result<Value, String> {
    let app = app.inner().clone();
    tauri::async_runtime::spawn_blocking(move || cli(&app)?.update_check())
        .await
        .map_err(|e| e.to_string())?
}

#[derive(Serialize)]
pub struct Mics {
    /// Empty: this system has its own place to choose one.
    names: Vec<String>,
    /// Windows does not let this app use one.
    refused: bool,
}

#[tauri::command(async)]
pub fn mic_list(app: State<'_, Arc<App>>) -> Mics {
    Mics {
        names: if app.fake { Vec::new() } else { mic::names() },
        refused: !app.fake && permissions::microphone_refused(),
    }
}

/// How loud the microphone is, while the window that shows it is on screen.
#[tauri::command(async)]
pub fn mic_level(handle: AppHandle, app: State<'_, Arc<App>>) -> Result<f64, String> {
    let seen = handle.get_webview_window(POPOVER).and_then(|w| w.is_visible().ok());
    if seen != Some(true) {
        return Err("the window is closed".into());
    }
    app.mic_check.level()
}

#[tauri::command(async)]
pub fn mic_test_begin(app: State<'_, Arc<App>>) -> Result<(), AppError> {
    can_hear(&app, "dry-run", None)?;
    if app.bridge.busy() {
        return Err(AppError {
            code: "busy",
            detail: None,
        });
    }
    app.voice.stop();
    app.mic_check.begin()
}

/// The words the brain heard, "" for none. `cancel`: nobody waits for them any more.
#[tauri::command]
pub async fn mic_test_end(app: State<'_, Arc<App>>, cancel: bool) -> Result<String, AppError> {
    let check = app.mic_check.clone();
    if cancel {
        check.cancel();
        return Ok(String::new());
    }
    tauri::async_runtime::spawn_blocking(move || check.end())
        .await
        .map_err(|e| AppError {
            code: "generic",
            detail: Some(e.to_string()),
        })?
}

#[tauri::command(async)]
pub fn open_mic_settings() -> Result<(), String> {
    os::open_microphone_settings()
}

#[tauri::command(async)]
pub fn open_logs(app: State<'_, Arc<App>>) -> Result<(), String> {
    os::open_folder(&app.log.dir().ok_or("there is no log")?)
}

#[tauri::command]
pub fn permissions_check() -> Vec<Row> {
    permissions::check_now()
}

#[tauri::command]
pub async fn chatgpt_check(app: State<'_, Arc<App>>) -> Result<SignIn, String> {
    let app = app.inner().clone();
    tauri::async_runtime::spawn_blocking(move || cli(&app)?.chatgpt_check())
        .await
        .map_err(|e| e.to_string())?
}

/// The models to choose from; empty when there is no list, and a name is typed.
#[tauri::command]
pub async fn provider_models(app: State<'_, Arc<App>>, provider: String) -> Result<Vec<String>, String> {
    let app = app.inner().clone();
    tauri::async_runtime::spawn_blocking(move || cli(&app)?.provider_models(&provider).unwrap_or(Ok(Vec::new())))
        .await
        .map_err(|e| e.to_string())?
}

#[derive(Serialize)]
pub struct OnboardingView {
    flow: Flow,
    can_continue: bool,
    can_back: bool,
    may_send: bool,
}

fn facts(app: &App) -> Facts {
    Facts {
        model_ready: app.model_ready(),
        consent_covered: app.settings.get().consent_covered(),
    }
}

fn onboarding_view(flow: &Flow, f: Facts) -> OnboardingView {
    OnboardingView {
        can_continue: flow.can_continue(f),
        can_back: flow.can_go_back(),
        may_send: flow.may_send(f),
        flow: flow.clone(),
    }
}

/// The first-run flow. `action`: "state", "next", "back", "later", "restart".
/// The page left on is saved, so a closed first run resumes there.
#[tauri::command(async)]
pub fn onboarding(app: State<'_, Arc<App>>, action: String) -> Result<OnboardingView, String> {
    let f = facts(&app);
    let mut flow = app.flow.lock().unwrap();
    if flow.is_none() {
        let s = app.settings.get();
        *flow = Some(if s.onboarded {
            Flow {
                finished: true,
                ..Flow::default()
            }
        } else {
            Flow::resume(Some(&s.onboarding_step), f)
        });
    }
    let cur = flow.as_mut().expect("set above");
    match action.as_str() {
        "state" => {}
        "next" => {
            if cur.next(f) && cur.finished {
                app.settings.update(|s| s.onboarded = true)?;
                crate::sync_memory(&app.bridge, &app.settings.get());
            }
        }
        "back" => {
            cur.back();
        }
        "later" => {
            cur.later();
            app.settings.update(|s| s.onboarded = true)?;
            crate::sync_memory(&app.bridge, &app.settings.get());
        }
        "restart" => {
            *cur = Flow::default();
            app.settings.update(|s| s.onboarded = false)?;
            crate::sync_memory(&app.bridge, &app.settings.get());
        }
        _ => return Err("unknown onboarding action".into()),
    }
    if !cur.finished {
        let key = cur.step.key();
        let _ = app.settings.update(|s| s.onboarding_step = key.into());
    }
    Ok(onboarding_view(cur, f))
}
