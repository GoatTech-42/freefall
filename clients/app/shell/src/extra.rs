//! Settings, voice and speech-model commands of the shell. Every value the
//! webview sends is validated in `freefall-app-core` before it is stored or
//! reaches the brain's command line.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use freefall_app_core::brain;
use freefall_app_core::brain_cli::{BrainCli, InstallLine, SpeechStatus};
use freefall_app_core::bridge::AppError;
use freefall_app_core::hotkey::{self, HotkeySupport, Shortcut};
use freefall_app_core::models::{self, PROVIDERS, Provider};
use freefall_app_core::settings::Settings;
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
    hotkey: HotkeySupport,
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
}

pub fn view(app: &App) -> SettingsView {
    let s = app.settings.get();
    let layouts = hotkey::layouts_now();
    SettingsView {
        recipients: s.recipients(),
        consent_covered: s.consent_covered(),
        hotkey: app.hotkey.lock().unwrap().clone(),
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
        settings: s,
    }
}

#[tauri::command]
pub fn settings_get(app: State<'_, Arc<App>>) -> SettingsView {
    view(&app)
}

/// Apply a partial change: only the keys of `Settings` are accepted, the rest
/// is refused, and the merged result is validated as a whole.
#[tauri::command]
pub fn settings_set(handle: AppHandle, app: State<'_, Arc<App>>, patch: Value) -> Result<SettingsView, String> {
    let Value::Object(patch) = patch else {
        return Err("a settings change is an object".into());
    };
    if app.ptt.live() {
        return Err("End live voice before changing settings.".into());
    }
    let before = app.settings.get();
    let mut current = serde_json::to_value(&before).map_err(|e| e.to_string())?;
    let obj = current.as_object_mut().ok_or("settings are an object")?;
    for (k, v) in patch {
        if !obj.contains_key(&k) {
            return Err(format!("unknown setting {k}"));
        }
        obj.insert(k, v);
    }
    let merged: Settings = serde_json::from_value(current).map_err(|e| format!("bad setting: {e}"))?;
    let after = app.settings.update(|s| *s = merged)?;
    apply_change(&handle, &app, &before, &after);
    Ok(view(&app))
}

/// Side effects of a settings change.
fn apply_change(handle: &AppHandle, app: &Arc<App>, before: &Settings, after: &Settings) {
    if before.provider != after.provider || before.model != after.model {
        app.bridge.forget_context();
    }
    if before.talk_shortcut != after.talk_shortcut {
        register_talk(handle, app);
    }
    if !after.voice_on {
        app.voice.stop();
    }
    if before.mic_device != after.mic_device {
        app.ptt.set_device(&after.mic_device);
    }
    if before.drive_consent != after.drive_consent {
        // Revoking stops a Drive task at once.
        app.bridge.set_drive_consent(after.drive_consent);
    }
    if before.brain_args().ok() != after.brain_args().ok() || before.auto_start_brain != after.auto_start_brain {
        // The brain this app started restarts with the new model or speech settings.
        let (handle, app) = (handle.clone(), app.clone());
        std::thread::spawn(move || {
            app.brain.lock().unwrap().shutdown();
            let status = crate::ensure_brain(&app, true);
            let _ = handle.emit_to(POPOVER, "brain-status", status);
        });
    }
    crate::system::apply(app, before, after);
}

/// The user accepted the disclosure for everyone who would receive data now.
#[tauri::command]
pub fn accept_consent(app: State<'_, Arc<App>>) -> Result<SettingsView, String> {
    let recipients = app.settings.get().recipients();
    // The same answer the client core keeps for the command-line clients
    // (~/.freefall/client-consent.json), so the run's own consent step, which
    // checks the brain's live recipients, finds it. `--fake` keeps nothing.
    if !app.fake {
        let mut gate = freefall_client_core::consent::Gate::new(
            freefall_client_core::consent::default_path(),
            true,
            Box::new(|_| None),
        );
        gate.check(&recipients, &mut |_| {})?;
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
    let mut context = app.context.lock().unwrap();
    if *context != (mode.clone(), app_name.clone()) && app.ptt.live() {
        app.ptt.cancel();
    }
    *context = (mode, app_name);
}

fn check_ready(app: &App) -> Result<(String, Option<String>), AppError> {
    let s = app.settings.get();
    if !s.consent_covered() {
        return Err(AppError {
            code: "consent",
            detail: None,
        });
    }
    let (mode, private) = app.context.lock().unwrap().clone();
    Ok((models::effective_mode(&s.provider, &mode).to_string(), private))
}

/// Start talking (the popover's Talk button; the hotkey does the same).
#[tauri::command]
pub fn ptt_press(app: State<'_, Arc<App>>, previous: Option<u64>, live: Option<bool>) -> Result<(), AppError> {
    let (mode, private) = check_ready(&app)?;
    app.voice.stop();
    app.ptt
        .begin(&mode, private.as_deref(), previous, live.unwrap_or(false))
}

#[tauri::command]
pub fn ptt_release(handle: AppHandle, app: State<'_, Arc<App>>) {
    if app.bridge.tasks().last().is_some_and(|t| t.mode == "drive") {
        crate::hide(&handle, POPOVER);
    }
    app.ptt.release();
}

/// (Re)register the talk shortcut for this session. Wayland has no global
/// shortcuts; the state says so and the UI offers the Talk button.
pub fn register_talk(handle: &AppHandle, app: &Arc<App>) {
    let support = hotkey::support(&|k| std::env::var(k).ok());
    let gs = handle.global_shortcut();
    let _ = gs.unregister_all();
    if support != HotkeySupport::Global {
        *app.hotkey.lock().unwrap() = support;
        return;
    }
    let text = app.settings.get().talk_shortcut;
    let Some(sc) = Shortcut::parse(&text) else {
        *app.hotkey.lock().unwrap() = HotkeySupport::Failed {
            detail: "unknown shortcut".into(),
        };
        return;
    };
    // The shortcut opens or closes the bar; there the user types, or clicks the
    // mic to talk (press and release no longer drive the microphone).
    let result = gs.on_shortcut(sc.accelerator().as_str(), move |h, _s, event| {
        if event.state() == ShortcutState::Pressed {
            crate::toggle_popover(h);
        }
    });
    *app.hotkey.lock().unwrap() = match result {
        Ok(()) => HotkeySupport::Global,
        Err(e) => HotkeySupport::Failed { detail: e.to_string() },
    };
}

fn cli(_app: &App) -> Result<BrainCli, String> {
    let exe = std::env::current_exe().unwrap_or_default();
    brain::find_python(&exe, crate::resource_dir().as_deref(), &|k| std::env::var(k).ok())
        .map(|p| BrainCli::new(&p))
        .ok_or_else(|| "no brain was found (set FREEFALL_BRAIN_PYTHON for a development brain)".to_string())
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
use freefall_app_core::onboarding::{Facts, Flow, Step};
use freefall_app_core::permissions::{self, Row};

#[tauri::command]
pub fn history_list(app: State<'_, Arc<App>>) -> Vec<Entry> {
    app.history.list()
}

#[tauri::command]
pub fn history_clear(app: State<'_, Arc<App>>) -> Result<(), String> {
    app.history.clear()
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

#[tauri::command]
pub fn permissions_check() -> Vec<Row> {
    permissions::check_now()
}

#[tauri::command]
pub async fn chatgpt_check(app: State<'_, Arc<App>>) -> Result<SignIn, String> {
    let brain = cli(&app)?;
    tauri::async_runtime::spawn_blocking(move || brain.chatgpt_check())
        .await
        .map_err(|e| e.to_string())?
}

#[derive(Serialize)]
pub struct OnboardingView {
    flow: Flow,
    can_continue: bool,
    can_back: bool,
    can_skip: bool,
    skip_target: Option<Step>,
    may_send: bool,
    can_finish: bool,
    consent_covered: bool,
    permissions_ok: bool,
}

fn facts(app: &App) -> Facts {
    Facts {
        consent_covered: app.settings.get().consent_covered(),
        permissions_ok: permissions::all_ok(&permissions::check_now()),
    }
}

fn onboarding_view(flow: &Flow, f: Facts) -> OnboardingView {
    OnboardingView {
        can_continue: flow.can_continue(f),
        can_back: flow.can_go_back(),
        can_skip: flow.can_skip(),
        skip_target: flow.skip_target(),
        may_send: flow.may_send(f),
        can_finish: flow.can_finish(f),
        consent_covered: f.consent_covered,
        permissions_ok: f.permissions_ok,
        flow: flow.clone(),
    }
}

/// The first-run flow. `action`: "state", "next", "back", "skip", "restart".
/// The page left on is saved, so a closed first run resumes there.
#[tauri::command]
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
            }
        }
        "back" => {
            cur.back();
        }
        "skip" => {
            cur.skip(f);
        }
        "restart" => {
            *cur = Flow::default();
            app.settings.update(|s| s.onboarded = false)?;
        }
        _ => return Err("unknown onboarding action".into()),
    }
    if !cur.finished {
        let key = cur.step.key();
        let _ = app.settings.update(|s| s.onboarding_step = key.into());
    }
    Ok(onboarding_view(cur, f))
}

/// One Ollama model for the bar's model picker. `vision`: it can read a
/// screenshot, which the planner needs.
#[derive(Serialize)]
pub struct OllamaModel {
    name: String,
    vision: bool,
}

/// A JSON call to the local Ollama server (loopback only, HTTP/1.0, no proxy).
fn ollama_json(method: &str, path: &str, body: &str) -> Result<Value, String> {
    use std::io::{Read, Write};
    use std::time::Duration;
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 11434));
    let mut s = std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(800))
        .map_err(|_| "Ollama is not running on this computer".to_string())?;
    s.set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| e.to_string())?;
    write!(
        s,
        "{method} {path} HTTP/1.0\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    s.take(8 * 1024 * 1024)
        .read_to_end(&mut raw)
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&raw);
    let (_, json) = text.split_once("\r\n\r\n").ok_or("no reply from Ollama")?;
    serde_json::from_str(json).map_err(|e| e.to_string())
}

/// The models installed in Ollama, vision-capable ones first.
#[tauri::command]
pub async fn ollama_models() -> Result<Vec<OllamaModel>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let tags = ollama_json("GET", "/api/tags", "")?;
        let mut out: Vec<OllamaModel> = tags["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m["name"].as_str().map(str::to_string))
            .map(|name| {
                let body = serde_json::json!({ "model": name }).to_string();
                let vision = ollama_json("POST", "/api/show", &body)
                    .map(|v| {
                        v["capabilities"]
                            .as_array()
                            .is_some_and(|c| c.iter().any(|x| x == "vision"))
                    })
                    .unwrap_or(false);
                OllamaModel { name, vision }
            })
            .collect();
        out.sort_by_key(|m| !m.vision);
        Ok(out)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The bar sizes its window to its content (logical pixels, clamped).
#[tauri::command]
pub fn fit_popover(handle: AppHandle, height: f64) {
    if let Some(w) = handle.get_webview_window(POPOVER) {
        let _ = w.set_size(tauri::LogicalSize::new(crate::BAR_WIDTH, height.clamp(64.0, 760.0)));
    }
}

/// The ChatGPT plan's models, asked of the brain (which runs the user's Codex CLI).
#[tauri::command]
pub async fn codex_models(app: State<'_, Arc<App>>) -> Result<Value, String> {
    let cli = cli(&app)?;
    tauri::async_runtime::spawn_blocking(move || cli.codex_models())
        .await
        .map_err(|e| e.to_string())?
}

/// The microphones the user can choose from (Windows; empty elsewhere).
#[tauri::command]
pub async fn list_mics() -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(freefall_app_core::mic::input_devices)
        .await
        .map_err(|e| e.to_string())
}

/// How loud the open microphone is (0..1), for the bar's waveform.
#[tauri::command]
pub fn mic_level(app: State<'_, Arc<App>>) -> Option<f32> {
    app.ptt.recording().then(|| app.ptt.level())
}

/// Esc in the bar.
#[tauri::command]
pub fn hide_popover(handle: AppHandle, app: State<'_, Arc<App>>) {
    app.ptt.cancel();
    if let Some(w) = handle.get_webview_window(POPOVER) {
        let _ = w.hide();
    }
}
