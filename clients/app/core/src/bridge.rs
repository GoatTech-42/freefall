//! Runs the existing `freefall-client-core` session for the app: one task at a
//! time, on its own thread, against the brain, with the OS backend (or the
//! fakes).
//!
//! Stop reuses the client's own kill path: it injects Esc twice into the
//! session's user-input monitor, so held input is released and the task ends
//! exactly as if the user had pressed Esc twice.
//!
//! Drive mode runs only with the user's consent (`set_drive_consent`, from
//! Settings); without it the bridge refuses it, as the headless clients do.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use freefall_client_core::backend::{Input, TypedCheck};
use freefall_client_core::consent;
use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::privacy::{self, TargetBinding};
use freefall_client_core::protocol::Mode;
use freefall_client_core::runner::{self, Args, UiHooks};
use freefall_client_core::safety::{UserEvent, UserEventKind};
use freefall_client_core::session::UserMonitor;
use freefall_client_core::ui::{AudioMsg, CompanionState, ConfirmAnswer, UiEvent};
use serde::Serialize;

use crate::memory::Memory;
use crate::os::{AppEntry, BackendFactory, DisplayEntry};
use crate::overlay::OverlayModel;
use crate::owner::OwnerToken;

pub const MODES: [Mode; 4] = [Mode::DryRun, Mode::Background, Mode::Guide, Mode::Drive];
/// The id of the confirm pill's consent question (a confirmation of the brain has its own).
pub const CONSENT_ID: &str = "consent";
/// Longest a task runs. Stop and Esc twice end it at any time before; the
/// words `result.failed.time.text` name this limit.
pub const TASK_SECONDS: u64 = 60 * 60;
const CONSENT_WAIT: Duration = Duration::from_secs(120);
const MAX_LINES: usize = 500;
const MAX_TASKS: usize = 50;
const MAX_TEXT: usize = 4000;

/// A refusal with a stable code the UI translates; `detail` is English text
/// from the core, shown small under the translated line.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AppError {
    pub code: &'static str,
    pub detail: Option<String>,
}

impl AppError {
    pub(crate) fn new(code: &'static str) -> Self {
        AppError { code, detail: None }
    }
    pub(crate) fn with(code: &'static str, detail: impl Into<String>) -> Self {
        AppError {
            code,
            detail: Some(detail.into()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskState {
    Running,
    Done,
    Stopped,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct TaskInfo {
    pub id: u64,
    pub text: String,
    pub mode: &'static str,
    /// The app a Private mode task is bound to (as the user typed or picked it).
    pub app: Option<String>,
    pub state: TaskState,
    pub lines: Vec<String>,
    pub error: Option<String>,
    /// The answer of a task that ended without saying it.
    pub note: Option<String>,
}

/// Where task changes go (the Tauri shell emits them to the window).
pub trait EventSink: Send + Sync + 'static {
    fn task_changed(&self, task: &TaskInfo);
    /// The overlay or confirm pill changed (a new snapshot).
    fn overlay_changed(&self, _model: &OverlayModel) {}
    /// The agent said something (spoken replies, when on).
    fn said(&self, _text: &str) {}
    /// Esc twice or Stop: anything being spoken must stop.
    fn speech_stop(&self) {}
    /// Drive is about to use the real pointer and keyboard: this app's own
    /// windows leave, and the user's app is in front again. An error keeps the
    /// input from being sent.
    fn step_aside(&self) -> Result<(), String> {
        Ok(())
    }
}

/// Drive input that never lands in Freefall itself: before every batch the
/// app's windows step aside, and what would still hit one is not sent.
struct Aside {
    inner: Box<dyn Input>,
    sink: Arc<dyn EventSink>,
}

impl Input for Aside {
    fn name(&self) -> &'static str {
        self.inner.name()
    }
    fn take_typed_check(&mut self) -> Option<TypedCheck> {
        self.inner.take_typed_check()
    }
    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        self.sink.step_aside()?;
        self.inner.post(events, mode, target)
    }
    fn held(&self) -> Vec<String> {
        self.inner.held()
    }
    fn release_all(&mut self) -> Result<Vec<String>, String> {
        self.inner.release_all()
    }
    fn let_go(&mut self) -> Result<Vec<String>, String> {
        self.inner.let_go()
    }
}

pub struct NullSink;
impl EventSink for NullSink {
    fn task_changed(&self, _: &TaskInfo) {}
}

#[derive(Debug, Clone)]
pub struct BridgeConfig {
    pub brain_url: String,
    /// Longest a task may run, in seconds.
    pub seconds: u64,
}

struct Shared {
    tasks: Vec<TaskInfo>,
    stop: Option<Arc<AtomicBool>>,
    next_id: u64,
    overlay: OverlayModel,
    /// Answers from the pill, drained by the session.
    answers: Vec<ConfirmAnswer>,
    /// Push-to-talk audio for the running voice task, drained by its session.
    audio: Vec<AudioMsg>,
    /// A voice task is waiting for audio (the key is, or was, held).
    voice: bool,
    /// The user allowed Drive mode (Settings). Off by default and revocable.
    drive_consent: bool,
    /// The token of the brain this app started (None: someone else's brain).
    owner: Option<OwnerToken>,
    /// Where the brain really is when the launcher moved it off a busy port.
    brain_url: Option<String>,
    /// The address of the user's own server the brain of this app was started with.
    server: Option<String>,
    /// The display full screen tasks share, by its key. None: display 1.
    display: Option<String>,
    /// Where the display of the running full screen task begins: the drawings
    /// belong there. None: the main display.
    drawn_at: Option<[f64; 2]>,
}

#[derive(Clone)]
pub struct Bridge {
    cfg: BridgeConfig,
    factory: Arc<dyn BackendFactory>,
    sink: Arc<dyn EventSink>,
    shared: Arc<Mutex<Shared>>,
    /// Off until the app says otherwise ([`Bridge::memory`]).
    memory: Memory,
}

impl Bridge {
    pub fn new(cfg: BridgeConfig, factory: Arc<dyn BackendFactory>, sink: Arc<dyn EventSink>) -> Self {
        Bridge {
            memory: Memory::in_memory(),
            cfg,
            factory,
            sink,
            shared: Arc::new(Mutex::new(Shared {
                tasks: Vec::new(),
                stop: None,
                next_id: 1,
                overlay: OverlayModel::default(),
                answers: Vec::new(),
                audio: Vec::new(),
                voice: false,
                drive_consent: false,
                owner: None,
                brain_url: None,
                server: None,
                display: None,
                drawn_at: None,
            })),
        }
    }

    /// Keep the user's memory here; set before the first task.
    pub fn with_memory(mut self, memory: Memory) -> Self {
        self.memory = memory;
        self
    }

    pub fn memory(&self) -> &Memory {
        &self.memory
    }

    pub fn tasks(&self) -> Vec<TaskInfo> {
        self.shared.lock().unwrap().tasks.clone()
    }

    /// Drive mode uses the real pointer and keyboard. It runs only while the
    /// user's consent is on; turning it off stops a Drive task at once.
    pub fn set_drive_consent(&self, on: bool) {
        let stop = {
            let mut s = self.shared.lock().unwrap();
            s.drive_consent = on;
            let driving = s
                .tasks
                .iter()
                .any(|t| t.state == TaskState::Running && t.mode == "drive");
            (!on && driving).then(|| s.stop.clone()).flatten()
        };
        if let Some(flag) = stop {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// The owner token of the brain this app started. Sessions present its
    /// proof; Drive mode needs it (the brain honours Drive consent only from
    /// the app that started it).
    /// The brain's current URL (the launcher moves it when another program holds the port).
    pub fn set_brain_url(&self, url: &str) {
        self.shared.lock().unwrap().brain_url = Some(url.to_string());
    }

    /// A task is running now.
    pub fn busy(&self) -> bool {
        self.shared.lock().unwrap().stop.is_some()
    }

    pub fn set_owner(&self, token: Option<OwnerToken>) {
        self.shared.lock().unwrap().owner = token;
    }

    /// The user's own server the brain of this app was started with: the live
    /// consent question names its address.
    pub fn set_server(&self, url: Option<&str>) {
        self.shared.lock().unwrap().server = url.map(str::to_string);
    }

    pub fn overlay(&self) -> OverlayModel {
        self.shared.lock().unwrap().overlay.clone()
    }

    /// Running apps for the Private mode picker.
    pub fn list_apps(&self) -> Result<Vec<AppEntry>, AppError> {
        let apps = self.factory.list_apps().map_err(|e| AppError::with("backend", e))?;
        Ok(shown(apps))
    }

    /// Displays for the full screen picker.
    pub fn list_displays(&self) -> Result<Vec<DisplayEntry>, AppError> {
        self.factory.list_displays().map_err(|e| AppError::with("backend", e))
    }

    /// The display the next full screen tasks share: a `DisplayEntry::key`,
    /// or None for the main one. A Private mode task follows its app instead.
    pub fn set_display(&self, key: Option<&str>) {
        self.shared.lock().unwrap().display = key.map(str::to_string);
    }

    /// The number the chosen display has now. One that is gone fails the
    /// task: it never falls back to a screen the user did not choose.
    fn display_now(&self) -> Result<Option<u32>, String> {
        let Some(key) = self.shared.lock().unwrap().display.clone() else {
            return Ok(None);
        };
        let there = self.factory.list_displays()?;
        let found = there
            .iter()
            .find(|d| d.key == key)
            .ok_or("the display you chose is not connected, so nothing was shared. Connect it or choose another one")?;
        self.shared.lock().unwrap().drawn_at = Some([found.bounds[0], found.bounds[1]]);
        Ok(Some(found.id))
    }

    pub fn drawn_at(&self) -> Option<[f64; 2]> {
        self.shared.lock().unwrap().drawn_at
    }

    /// The user's answer from the confirm pill. Only an open confirmation
    /// takes it; the session ignores an id it does not know.
    pub fn answer_confirm(&self, confirm_id: &str, approved: bool) {
        self.shared.lock().unwrap().answers.push(ConfirmAnswer {
            confirm_id: confirm_id.to_string(),
            approved,
        });
    }

    /// Start a task. Returns its id at once; progress arrives through the sink.
    /// `private` binds the task to one app (Private mode).
    pub fn ask(&self, text: &str, mode: &str, private: Option<&str>) -> Result<u64, AppError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(AppError::new("empty"));
        }
        self.start(Some(text), mode, private)
    }

    /// The talk key went down: start a voice task. The session connects now;
    /// audio follows through [`Bridge::voice_chunk`] and [`Bridge::voice_end`].
    pub fn voice_begin(&self, mode: &str, private: Option<&str>) -> Result<u64, AppError> {
        let id = self.start(None, mode, private)?;
        self.shared.lock().unwrap().voice = true;
        Ok(id)
    }

    /// 24 kHz mono PCM16 little endian from the microphone. Dropped unless a voice task runs.
    pub fn voice_chunk(&self, pcm: Vec<u8>) {
        let mut s = self.shared.lock().unwrap();
        if s.voice {
            s.audio.push(AudioMsg::Chunk(pcm));
        }
    }

    /// The talk key came up: the brain transcribes what it was sent.
    pub fn voice_end(&self) {
        let mut s = self.shared.lock().unwrap();
        if s.voice {
            s.audio.push(AudioMsg::End);
            s.voice = false;
        }
    }

    fn start(&self, text: Option<&str>, mode: &str, private: Option<&str>) -> Result<u64, AppError> {
        let private = private.map(str::trim).filter(|p| !p.is_empty());
        if private.is_some_and(|p| p.chars().count() > 100 || p.chars().any(char::is_control)) {
            return Err(AppError::with("generic", "bad app name"));
        }
        let text = text.map(str::trim);
        if text.is_some_and(|t| t.chars().count() > MAX_TEXT) {
            return Err(AppError::with("generic", "request too long"));
        }
        let mode = Mode::parse(mode).ok_or_else(|| AppError::with("generic", "unknown mode"))?;
        if mode == Mode::Drive {
            let s = self.shared.lock().unwrap();
            if !s.drive_consent {
                return Err(AppError::new("drive_gated"));
            }
            if s.owner.is_none() {
                return Err(AppError::new("drive_owner"));
            }
        }
        let (id, stop) = {
            let mut s = self.shared.lock().unwrap();
            if s.stop.is_some() {
                return Err(AppError::new("busy"));
            }
            let id = s.next_id;
            s.next_id += 1;
            let stop = Arc::new(AtomicBool::new(false));
            s.stop = Some(stop.clone());
            s.tasks.push(TaskInfo {
                id,
                text: text.unwrap_or_default().to_string(),
                mode: mode.as_str(),
                app: private.map(str::to_string),
                state: TaskState::Running,
                lines: Vec::new(),
                error: None,
                note: None,
            });
            if s.tasks.len() > MAX_TASKS {
                s.tasks.remove(0);
            }
            s.overlay.begin_task();
            s.answers.clear();
            s.audio.clear();
            s.voice = false;
            (id, stop)
        };
        self.emit(id);
        self.emit_overlay();
        let this = self.clone();
        let text = text.map(str::to_string);
        let private = private.map(str::to_string);
        std::thread::spawn(move || this.run(id, text, mode, private, stop));
        Ok(id)
    }

    /// Ask the running task to stop (Esc twice, as the client sees it).
    pub fn stop(&self, id: u64) -> bool {
        let s = self.shared.lock().unwrap();
        let running = s.tasks.iter().any(|t| t.id == id && t.state == TaskState::Running);
        match (&s.stop, running) {
            (Some(flag), true) => {
                flag.store(true, Ordering::SeqCst);
                true
            }
            _ => false,
        }
    }

    /// Stop whatever runs now (the tray menu names no task).
    pub fn stop_running(&self) -> bool {
        self.running().is_some_and(|id| self.stop(id))
    }

    /// The task that runs now.
    pub fn running(&self) -> Option<u64> {
        let s = self.shared.lock().unwrap();
        s.tasks.iter().find(|t| t.state == TaskState::Running).map(|t| t.id)
    }

    /// The running task was told to stop and has not ended yet, or just has.
    #[cfg(test)]
    pub(crate) fn stopping(&self) -> bool {
        let s = self.shared.lock().unwrap();
        s.stop.as_ref().is_none_or(|f| f.load(Ordering::SeqCst))
    }

    fn update(&self, id: u64, f: impl FnOnce(&mut TaskInfo)) {
        {
            let mut s = self.shared.lock().unwrap();
            if let Some(t) = s.tasks.iter_mut().find(|t| t.id == id) {
                f(t);
            }
        }
        self.emit(id);
    }

    fn emit(&self, id: u64) {
        let task = self.shared.lock().unwrap().tasks.iter().find(|t| t.id == id).cloned();
        if let Some(t) = task {
            self.sink.task_changed(&t);
        }
    }

    fn run(&self, id: u64, text: Option<String>, mode: Mode, private: Option<String>, stop: Arc<AtomicBool>) {
        // A crash in here is a failed task too: everything that waits for its
        // end (Stop, the next request, the windows kept out of the picture) goes on.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.run_session(id, text.as_deref(), mode, private.as_deref(), &stop)
        }))
        .unwrap_or_else(|_| Err("Freefall ran into a problem of its own and ended the task".into()));
        let stopped = stop.load(Ordering::SeqCst);
        self.update(id, |t| match (&result, stopped) {
            (_, true) => t.state = TaskState::Stopped,
            (Ok(()), _) => t.state = TaskState::Done,
            (Err(e), _) if e == "task stopped" => t.state = TaskState::Stopped,
            (Err(e), _) => {
                t.state = TaskState::Failed;
                t.error = Some(e.clone());
            }
        });
        {
            let mut s = self.shared.lock().unwrap();
            s.stop = None;
            s.voice = false;
            s.audio.clear();
            let (state, error) = match (&result, stopped) {
                (_, true) => (CompanionState::Paused, None),
                (Ok(()), _) => (CompanionState::Done, None),
                (Err(e), _) if e == "task stopped" => (CompanionState::Paused, None),
                (Err(e), _) => (CompanionState::Error, Some(e.clone())),
            };
            s.overlay.end_task(state, error);
        }
        self.emit_overlay();
    }

    /// Where the brain of this app sends to, when that is the user's own
    /// server. Another brain was started with an address of its own.
    fn server_given(&self) -> Option<(&'static str, String)> {
        let s = self.shared.lock().unwrap();
        s.owner.as_ref()?;
        Some(("openai-compatible", s.server.clone()?))
    }

    /// The consent question of a real run, shown on the confirm pill. Enter (a
    /// yes) comes back for Now, `n` for Cancel; no answer in two minutes, or a
    /// Stop, is no answer at all (the run then sends no frame). `idle` reads the
    /// brain socket, so the session outlives a slow answer (public #2555).
    fn ask_consent(&self, question: &str, idle: &mut dyn FnMut()) -> Option<String> {
        let shown = pill_question(question);
        {
            let mut s = self.shared.lock().unwrap();
            s.answers.retain(|a| a.confirm_id != CONSENT_ID);
            s.overlay.apply(&UiEvent::Confirm {
                confirm_id: CONSENT_ID.into(),
                summary: shown,
                countdown_s: CONSENT_WAIT.as_secs_f64(),
            });
        }
        self.emit_overlay();
        let end = std::time::Instant::now() + CONSENT_WAIT;
        let answer = loop {
            {
                let mut s = self.shared.lock().unwrap();
                if let Some(i) = s.answers.iter().position(|a| a.confirm_id == CONSENT_ID) {
                    break Some(s.answers.remove(i).approved);
                }
                if s.stop.as_ref().is_some_and(|f| f.load(Ordering::SeqCst)) {
                    break None;
                }
            }
            if std::time::Instant::now() >= end {
                break None;
            }
            idle();
            std::thread::sleep(Duration::from_millis(50));
        };
        self.shared.lock().unwrap().overlay.apply(&UiEvent::ConfirmClosed {
            confirm_id: CONSENT_ID.into(),
            approved: answer == Some(true),
            reason: if answer.is_some() { "answered" } else { "timeout" },
        });
        self.emit_overlay();
        answer.map(|yes| if yes { "\n".to_string() } else { "n\n".to_string() })
    }

    /// True when this gave the task its name.
    fn name_voice_task(&self, id: u64, title: &str) -> bool {
        let named = {
            let mut s = self.shared.lock().unwrap();
            s.tasks
                .iter_mut()
                .find(|t| t.id == id && t.text.is_empty())
                .map(|t| t.text = title.to_string())
                .is_some()
        };
        if named {
            self.memory.record(title);
            self.emit(id);
        }
        named
    }

    /// A finished task that said nothing left its answer in a note.
    fn answer_with(&self, id: u64, note: Option<&str>) {
        if let Some(note) = note.map(str::trim).filter(|n| !n.is_empty()) {
            self.update(id, |t| t.note = Some(note.to_string()));
        }
    }

    fn emit_overlay(&self) {
        let m = self.shared.lock().unwrap().overlay.clone();
        self.sink.overlay_changed(&m);
    }

    /// The apps the user never shows the model. A task in one of them ends.
    pub fn hide_apps(&self, apps: &[String]) {
        privacy::set_never_shown(apps);
        let inside = |t: &TaskInfo| t.state == TaskState::Running && t.app.as_deref().is_some_and(privacy::never_shown);
        if self.tasks().iter().any(inside) {
            self.stop_running();
        }
    }

    /// An app the user never shows the model is not one to share either: its
    /// frames would be black, but its controls are read by name. When a list
    /// exists and nothing tells which app this is, it is not shared.
    fn may_share(&self, pid: u32) -> Result<(), String> {
        if !privacy::any_never_shown() {
            return Ok(());
        }
        let hidden = "Settings, Privacy says that the model never sees this app. Take it off the list to share it.";
        let apps = self.factory.list_apps()?;
        match apps.iter().find(|a| a.pid == pid) {
            Some(a) if !privacy::never_shown(&a.name) => Ok(()),
            _ => Err(hidden.into()),
        }
    }

    fn run_session(
        &self,
        id: u64,
        text: Option<&str>,
        mode: Mode,
        private: Option<&str>,
        stop: &Arc<AtomicBool>,
    ) -> Result<(), String> {
        self.shared.lock().unwrap().drawn_at = None;
        let display = if private.is_none() { self.display_now()? } else { None };
        let mut prepared = self.factory.build(mode, private)?;
        if private.is_some() {
            self.may_share(prepared.hooks.target.pid)?;
        }
        if mode == Mode::Drive {
            prepared.backends.input = Box::new(Aside {
                inner: prepared.backends.input,
                sink: self.sink.clone(),
            });
            // From the first look at the screen on the user's app is in front.
            // A spoken request keeps the window until it is heard: the button
            // held in it is what ends the recording.
            if text.is_some() {
                let _ = self.sink.step_aside();
            }
        }
        prepared.hooks.user_events = with_stop(prepared.hooks.user_events, stop.clone());
        // The brain this app started proves its token before anything is sent
        // (the client core's owner handshake); any other brain is named unverified.
        prepared.hooks.owner_token = self
            .shared
            .lock()
            .unwrap()
            .owner
            .as_ref()
            .map(|t| t.expose().to_string());
        prepared.hooks.base_url = self.server_given();
        // Real runs: the client core asks who receives the screen before the first frame and
        // keeps the answer in ~/.freefall/client-consent.json, as the command-line clients do.
        // Here the question goes to the confirm pill and the answer comes back from it.
        if self.factory.label() != "fake" {
            let me = self.clone();
            prepared.hooks.consent = Some(consent::Gate::new(
                consent::default_path(),
                false,
                Box::new(move |question: &str, idle: &mut dyn FnMut()| me.ask_consent(question, idle)),
            ));
        }
        let args = Args {
            brain: self
                .shared
                .lock()
                .unwrap()
                .brain_url
                .clone()
                .unwrap_or_else(|| self.cfg.brain_url.clone()),
            text: text.map(str::to_string),
            mode,
            private: private.map(|name| prepared.app.take().unwrap_or_else(|| name.to_string())),
            fake: false,
            seconds: self.cfg.seconds,
            yes: false,
            voice: None,
            live: false,
            live_provider: None,
            speak: false,
            drive_consent: false,
            confirm_ask: false,
            // Password manager windows stay black in every frame.
            show_password_managers: false,
            display,
        };
        let name = self.factory.client_name();
        let this = self.clone();
        let observer = self.clone();
        let answers = self.clone();
        // Read before this request is recorded, so it is not its own history.
        let memory = self.memory.context();
        if let Some(text) = text {
            self.memory.record(text);
        }
        let ui = UiHooks {
            memory,
            observer: Some(Box::new(move |e: UiEvent| {
                match &e {
                    UiEvent::Say { text } => observer.sink.said(text),
                    UiEvent::Stopped => observer.sink.speech_stop(),
                    // A spoken request has no text until the brain has heard it.
                    UiEvent::Task { title, note, .. } => {
                        observer.answer_with(id, note.as_deref());
                        if observer.name_voice_task(id, title) && mode == Mode::Drive {
                            let _ = observer.sink.step_aside();
                        }
                    }
                    _ => {}
                }
                observer.shared.lock().unwrap().overlay.apply(&e);
                observer.emit_overlay();
            })),
            answers: Some(Box::new(move || {
                std::mem::take(&mut answers.shared.lock().unwrap().answers)
            })),
            drive_consent: mode == Mode::Drive && self.shared.lock().unwrap().drive_consent,
            audio: text.is_none().then(|| {
                let audio = self.clone();
                Box::new(move || std::mem::take(&mut audio.shared.lock().unwrap().audio)) as _
            }),
        };
        runner::run_with_ui(&name, &args, prepared.backends, prepared.hooks, ui, move |line| {
            this.update(id, |t| {
                t.lines.push(line);
                if t.lines.len() > MAX_LINES {
                    t.lines.remove(0);
                }
            })
        })
    }
}

/// Wrap the OS monitor: once `stop` is set, report Esc twice (once).
fn with_stop(mut inner: UserMonitor, stop: Arc<AtomicBool>) -> UserMonitor {
    let mut sent = false;
    Box::new(move || {
        let mut events = inner();
        if stop.load(Ordering::SeqCst) && !sent {
            sent = true;
            for t in [0.0, 0.1] {
                events.push(UserEvent {
                    kind: UserEventKind::KeyDown { escape: true },
                    tag: 0,
                    t,
                });
            }
        }
        events
    })
}

/// The consent question as the pill shows it: who is new comes first, since a
/// long list scrolls, and nobody on it is left out.
fn pill_question(question: &str) -> String {
    let end = question.rfind(" No screen is sent before you accept.");
    let asked = &question[..end.unwrap_or(question.len())];
    match asked.rfind(" The recipients changed since") {
        Some(at) => format!("{} {}", asked[at..].trim(), &asked[..at]),
        None => asked.to_string(),
    }
}

/// How long the UI waits for a finished task in tests.
pub const TEST_WAIT: Duration = Duration::from_secs(30);

fn shown(mut apps: Vec<AppEntry>) -> Vec<AppEntry> {
    apps.retain(|a| !privacy::never_shown(&a.name));
    apps
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::os::FakeFactory;
    use std::sync::Mutex as M;

    #[derive(Default)]
    struct Rec(M<Vec<TaskInfo>>);
    impl EventSink for Rec {
        fn task_changed(&self, t: &TaskInfo) {
            self.0.lock().unwrap().push(t.clone());
        }
    }

    fn bridge(url: &str) -> (Bridge, Arc<Rec>) {
        let rec = Arc::new(Rec::default());
        let b = Bridge::new(
            BridgeConfig {
                brain_url: url.into(),
                seconds: 5,
            },
            Arc::new(FakeFactory),
            rec.clone(),
        );
        (b, rec)
    }

    fn wait_not_running(b: &Bridge, id: u64) -> TaskInfo {
        let end = std::time::Instant::now() + TEST_WAIT;
        loop {
            let t = b.tasks().into_iter().find(|t| t.id == id).unwrap();
            if t.state != TaskState::Running || std::time::Instant::now() > end {
                return t;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn drive_is_refused_until_the_user_consents_and_again_after_revoking() {
        let (b, _) = bridge("ws://127.0.0.1:1/v1/session");
        assert_eq!(b.ask("do it", "drive", None).unwrap_err().code, "drive_gated");
        b.set_drive_consent(true);
        assert_eq!(
            b.ask("do it", "drive", None).unwrap_err().code,
            "drive_owner",
            "the brain honours Drive only from the app that started it"
        );
        b.set_owner(Some(OwnerToken::from_string("t")));
        let id = b.ask("do it", "drive", None).unwrap();
        wait_not_running(&b, id);
        b.set_drive_consent(false);
        assert_eq!(b.ask("do it", "drive", None).unwrap_err().code, "drive_gated");
        assert!(MODES.contains(&Mode::Drive), "still listed for the UI");
    }

    /// Notes the order of what happens, and may refuse to leave the front.
    #[derive(Default)]
    struct Stage {
        seen: M<Vec<&'static str>>,
        stays: bool,
    }
    impl EventSink for Stage {
        fn task_changed(&self, _: &TaskInfo) {}
        fn step_aside(&self) -> Result<(), String> {
            self.seen.lock().unwrap().push("aside");
            if self.stays {
                Err("still in front".into())
            } else {
                Ok(())
            }
        }
    }
    struct Hand(Arc<Stage>);
    impl Input for Hand {
        fn name(&self) -> &'static str {
            "hand"
        }
        fn post(&mut self, _: &[PlannedEvent], _: Mode, _: Option<TargetBinding>) -> Result<&'static str, String> {
            self.0.seen.lock().unwrap().push("input");
            Ok("hand")
        }
        fn held(&self) -> Vec<String> {
            vec!["shift".into()]
        }
        fn let_go(&mut self) -> Result<Vec<String>, String> {
            Ok(vec!["shift".into()])
        }
    }

    #[test]
    fn drive_input_waits_until_freefall_is_out_of_the_way() {
        let stage = Arc::new(Stage::default());
        let mut input = Aside {
            inner: Box::new(Hand(stage.clone())),
            sink: stage.clone(),
        };
        assert_eq!(input.post(&[], Mode::Drive, None).unwrap(), "hand");
        assert_eq!(*stage.seen.lock().unwrap(), ["aside", "input"]);
        assert_eq!((input.name(), input.held().len()), ("hand", 1));
        assert_eq!(input.let_go().unwrap(), ["shift"], "held input is still let go");

        let stage = Arc::new(Stage {
            stays: true,
            ..Default::default()
        });
        let mut input = Aside {
            inner: Box::new(Hand(stage.clone())),
            sink: stage.clone(),
        };
        assert!(input.post(&[], Mode::Drive, None).is_err());
        assert_eq!(*stage.seen.lock().unwrap(), ["aside"], "nothing is typed into Freefall");
    }

    #[test]
    fn a_long_task_gets_its_time_and_the_limit_is_said() {
        use crate::i18n::{Lang, t};
        let hours = TASK_SECONDS / 3600;
        assert!((1..=4).contains(&hours), "longer than five minutes, and still a limit");
        assert!(t(Lang::En, "result.failed.time.text").contains(&format!("after {hours} hour")));
        assert!(t(Lang::Nl, "result.failed.time.text").contains(&format!("na {hours} uur")));
    }

    #[test]
    fn an_app_the_model_never_sees_is_neither_listed_nor_shared() {
        // Another name than the other tests use: the list is one per process.
        let app = |name: &str, pid| AppEntry {
            ask: name.into(),
            name: name.into(),
            pid,
        };
        let apps = vec![app("FixtureApp", 1), app("Some-Diary", 2)];
        let (b, _) = bridge("ws://127.0.0.1:1/v1/session");
        assert_eq!(b.may_share(99), Ok(()), "without a list nothing is asked");
        b.hide_apps(&["some-diary".into()]);
        assert_eq!(shown(apps), vec![app("FixtureApp", 1)]);
        let known = b.factory.list_apps().unwrap()[0].pid;
        let (yes, unknown) = (b.may_share(known), b.may_share(known + 1));
        b.hide_apps(&[]);
        assert_eq!(yes, Ok(()));
        assert!(unknown.unwrap_err().contains("never sees this app"));
    }

    #[test]
    fn a_chosen_display_that_is_gone_fails_the_task_instead_of_sharing_another() {
        let (b, _) = bridge("ws://127.0.0.1:1/v1/session");
        assert_eq!(b.display_now(), Ok(None));
        let there = b.list_displays().unwrap();
        assert_eq!(
            (there.len(), there[0].name.as_str(), there[0].primary),
            (1, "Display 1", true)
        );
        b.set_display(Some(&there[0].key));
        assert_eq!(b.drawn_at(), None);
        assert_eq!(b.display_now(), Ok(Some(1)));
        assert_eq!(b.drawn_at(), Some([there[0].bounds[0], there[0].bounds[1]]));
        b.set_display(Some("unplugged"));
        let t = wait_not_running(&b, b.ask("look", "dry-run", None).unwrap());
        assert_eq!(t.state, TaskState::Failed);
        assert!(t.error.unwrap().contains("not connected"));
        // An app has its own display.
        let t = wait_not_running(&b, b.ask("look", "dry-run", Some("FixtureApp")).unwrap());
        assert!(!t.error.unwrap().contains("the display you chose"));
        assert_eq!(b.drawn_at(), None, "the last task was in an app");
        b.set_display(None);
        assert_eq!(b.display_now(), Ok(None));
    }

    #[test]
    fn bad_input_is_refused_before_any_session() {
        let (b, _) = bridge("ws://127.0.0.1:1/v1/session");
        assert_eq!(b.ask("   ", "dry-run", None).unwrap_err().code, "empty");
        assert_eq!(b.ask("x", "warp", None).unwrap_err().code, "generic");
        assert_eq!(
            b.ask(&"x".repeat(MAX_TEXT + 1), "dry-run", None).unwrap_err().code,
            "generic"
        );
        assert!(b.tasks().is_empty());
    }

    #[test]
    fn a_task_with_no_brain_fails_with_the_reason_and_frees_the_slot() {
        // Port 1 on loopback: nothing listens.
        let (b, rec) = bridge("ws://127.0.0.1:1/v1/session");
        let id = b.ask("hello", "dry-run", None).unwrap();
        let t = wait_not_running(&b, id);
        assert_eq!(t.state, TaskState::Failed);
        assert!(t.error.unwrap().contains("cannot reach the brain"));
        assert!(rec.0.lock().unwrap().len() >= 2, "started and finished events");
        // The slot is free again.
        assert!(b.ask("again", "guide", None).is_ok());
    }

    #[test]
    fn a_crash_ends_the_task_like_any_other_failure() {
        struct Crash;
        impl BackendFactory for Crash {
            fn client_name(&self) -> String {
                "crash/1".into()
            }
            fn label(&self) -> &'static str {
                "fake"
            }
            fn build(&self, _: Mode, _: Option<&str>) -> Result<crate::os::Prepared, String> {
                panic!("a backend that crashes (expected in this test)")
            }
            fn list_apps(&self) -> Result<Vec<AppEntry>, String> {
                Ok(vec![])
            }
        }
        let rec = Arc::new(Rec::default());
        let cfg = BridgeConfig {
            brain_url: "ws://127.0.0.1:1/v1/session".into(),
            seconds: 5,
        };
        let b = Bridge::new(cfg, Arc::new(Crash), rec.clone());
        let id = b.ask("hello", "dry-run", None).unwrap();
        assert_eq!(wait_not_running(&b, id).state, TaskState::Failed);
        let last = rec.0.lock().unwrap().last().unwrap().state;
        assert_eq!(last, TaskState::Failed, "the window hears of the end");
        let end = std::time::Instant::now() + TEST_WAIT;
        while b.busy() && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(b.ask("again", "dry-run", None).is_ok(), "the slot is free again");
    }

    #[test]
    fn the_note_of_a_silent_task_becomes_its_answer() {
        let (b, rec) = bridge("ws://127.0.0.1:1/v1/session");
        let id = b.ask("how many files", "dry-run", None).unwrap();
        wait_not_running(&b, id);
        b.answer_with(id, None);
        b.answer_with(id, Some("  "));
        assert_eq!(b.tasks()[0].note, None);
        b.answer_with(id, Some("There are 12 files."));
        assert_eq!(b.tasks()[0].note.as_deref(), Some("There are 12 files."));
        let sent = serde_json::to_value(rec.0.lock().unwrap().last().unwrap()).unwrap();
        assert_eq!(sent["note"], "There are 12 files.", "the window gets it");
    }

    #[test]
    fn everyone_on_the_consent_question_is_named_and_who_is_new_comes_first() {
        let names: Vec<String> = (0..30).map(|i| format!("the service number {i}")).collect();
        let q = format!(
            "Freefall sends your screen to {}, while this run lasts. The recipients changed since you last accepted: \
             {} is new. No screen is sent before you accept. Press Enter to accept",
            names.join(", "),
            names[29]
        );
        let shown = pill_question(&q);
        assert!(names.iter().all(|n| shown.contains(n)), "{shown}");
        assert!(shown.starts_with("The recipients changed") && shown.find("number 29").unwrap() < 100);
        assert!(shown.ends_with("while this run lasts."), "{shown}");
        assert_eq!(
            pill_question("Send it? No screen is sent before you accept. Enter"),
            "Send it?"
        );
    }

    #[test]
    fn only_the_brain_of_this_app_was_given_the_own_server() {
        let (b, _) = bridge("ws://127.0.0.1:1/v1/session");
        b.set_server(Some("https://a.example/v1"));
        assert_eq!(b.server_given(), None, "someone else's brain");
        b.set_owner(Some(OwnerToken::from_string("t")));
        assert_eq!(
            b.server_given(),
            Some(("openai-compatible", "https://a.example/v1".into()))
        );
        b.set_server(None);
        assert_eq!(b.server_given(), None);
    }

    #[test]
    fn stop_without_a_task_id_stops_the_one_that_runs() {
        let (b, _) = bridge("ws://127.0.0.1:1/v1/session");
        assert!(!b.stop_running(), "nothing runs");
        let stop = Arc::new(AtomicBool::new(false));
        {
            let mut s = b.shared.lock().unwrap();
            s.stop = Some(stop.clone());
            for (id, state) in [(1, TaskState::Done), (2, TaskState::Running)] {
                s.tasks.push(TaskInfo {
                    id,
                    text: "t".into(),
                    mode: "drive",
                    app: None,
                    state,
                    lines: vec![],
                    error: None,
                    note: None,
                });
            }
        }
        assert!(b.stop_running() && stop.load(Ordering::SeqCst));
    }

    #[test]
    fn a_non_loopback_brain_never_connects() {
        let (b, _) = bridge("ws://10.0.0.2:8765/v1/session");
        let id = b.ask("hello", "dry-run", None).unwrap();
        let t = wait_not_running(&b, id);
        assert_eq!(t.state, TaskState::Failed);
        assert!(t.error.unwrap().contains("loopback"));
    }

    #[test]
    fn stop_injects_esc_twice_once() {
        let stop = Arc::new(AtomicBool::new(false));
        let mut m = with_stop(Box::new(Vec::new), stop.clone());
        assert!(m().is_empty());
        stop.store(true, Ordering::SeqCst);
        let ev = m();
        assert_eq!(ev.len(), 2);
        assert!(
            ev.iter()
                .all(|e| matches!(e.kind, UserEventKind::KeyDown { escape: true }))
        );
        assert!(m().is_empty(), "only once");
    }

    #[test]
    fn the_consent_question_keeps_the_brain_connection_alive_until_the_answer() {
        let (b, _) = bridge("ws://127.0.0.1:1/ws");
        let mut idles = 0;
        let answerer = b.clone();
        let answer = b.ask_consent("Send your screen?", &mut || {
            idles += 1;
            if idles == 4 {
                answerer.answer_confirm(CONSENT_ID, true);
            }
        });
        assert_eq!(answer.as_deref(), Some("\n"));
        assert_eq!(idles, 4, "idle runs between looks for an answer");
    }

    #[test]
    fn stopping_an_unknown_or_finished_task_does_nothing() {
        let (b, _) = bridge("ws://127.0.0.1:1/v1/session");
        assert!(!b.stop(99));
        let id = b.ask("hello", "dry-run", None).unwrap();
        wait_not_running(&b, id);
        assert!(!b.stop(id));
    }
}
