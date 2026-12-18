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
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use freefall_client_core::consent;
use freefall_client_core::protocol::Mode;
use freefall_client_core::runner::{self, Args, UiHooks};
use freefall_client_core::safety::{UserEvent, UserEventKind};
use freefall_client_core::session::UserMonitor;
use freefall_client_core::ui::{AudioMsg, CompanionState, ConfirmAnswer, UiEvent};
use serde::Serialize;

use crate::os::{AppEntry, BackendFactory};
use crate::overlay::OverlayModel;
use crate::owner::OwnerToken;

pub const MODES: [Mode; 4] = [Mode::DryRun, Mode::Background, Mode::Guide, Mode::Drive];
/// The id of the confirm pill's consent question (a confirmation of the brain has its own).
pub const CONSENT_ID: &str = "consent";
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
    fn new(code: &'static str) -> Self {
        AppError { code, detail: None }
    }
    fn with(code: &'static str, detail: impl Into<String>) -> Self {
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
    // Only explicit continuations inherit this in-memory thread.
    thread: Vec<String>,
    context_start: u64,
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
}

#[derive(Clone)]
pub struct Bridge {
    cfg: BridgeConfig,
    factory: Arc<dyn BackendFactory>,
    sink: Arc<dyn EventSink>,
    shared: Arc<Mutex<Shared>>,
    idle: Arc<Condvar>,
}

impl Bridge {
    pub fn new(cfg: BridgeConfig, factory: Arc<dyn BackendFactory>, sink: Arc<dyn EventSink>) -> Self {
        Bridge {
            cfg,
            factory,
            sink,
            idle: Arc::new(Condvar::new()),
            shared: Arc::new(Mutex::new(Shared {
                tasks: Vec::new(),
                thread: Vec::new(),
                context_start: 1,
                stop: None,
                next_id: 1,
                overlay: OverlayModel::default(),
                answers: Vec::new(),
                audio: Vec::new(),
                voice: false,
                drive_consent: false,
                owner: None,
                brain_url: None,
            })),
        }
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

    pub fn set_owner(&self, token: Option<OwnerToken>) {
        self.shared.lock().unwrap().owner = token;
    }

    /// Don't carry earlier exchanges to a newly selected model or provider.
    pub fn forget_context(&self) {
        let mut s = self.shared.lock().unwrap();
        s.context_start = s.next_id;
        s.thread.clear();
    }

    pub fn overlay(&self) -> OverlayModel {
        self.shared.lock().unwrap().overlay.clone()
    }

    /// Running apps for the Private mode picker.
    pub fn list_apps(&self) -> Result<Vec<AppEntry>, AppError> {
        self.factory.list_apps().map_err(|e| AppError::with("backend", e))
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
        self.start(Some(text), mode, private, None)
    }

    pub fn follow_up(&self, text: &str, mode: &str, private: Option<&str>, previous: u64) -> Result<u64, AppError> {
        if text.trim().is_empty() {
            return Err(AppError::new("empty"));
        }
        self.start(Some(text), mode, private, Some(previous))
    }

    /// The talk key went down: start a voice task. The session connects now;
    /// audio follows through [`Bridge::voice_chunk`] and [`Bridge::voice_end`].
    pub fn voice_begin(&self, mode: &str, private: Option<&str>) -> Result<u64, AppError> {
        self.start(None, mode, private, None)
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

    pub(crate) fn start(
        &self,
        text: Option<&str>,
        mode: &str,
        private: Option<&str>,
        previous: Option<u64>,
    ) -> Result<u64, AppError> {
        let private = private.map(str::trim);
        if private == Some("") || (mode == "background" && private.is_none()) {
            return Err(AppError::new("pick_app"));
        }
        if private.is_some_and(|p| p.chars().count() > 100 || p.chars().any(char::is_control)) {
            return Err(AppError::with("generic", "bad app name"));
        }
        let text = text.map(str::trim);
        if text.is_some_and(|t| t.chars().count() > MAX_TEXT) {
            return Err(AppError::with("generic", "request too long"));
        }
        let mode = Mode::parse(mode).ok_or_else(|| AppError::with("generic", "unknown mode"))?;
        let (id, stop, context) = {
            let mut s = self.shared.lock().unwrap();
            if mode == Mode::Drive && !s.drive_consent {
                return Err(AppError::new("drive_gated"));
            }
            if mode == Mode::Drive && s.owner.is_none() {
                return Err(AppError::new("drive_owner"));
            }
            let context = if let Some(previous) = previous {
                let matches = |t: &TaskInfo| {
                    t.id == previous && t.mode == mode.as_str() && t.app.as_deref() == private && !t.text.is_empty()
                };
                if previous < s.context_start || !s.tasks.last().is_some_and(matches) {
                    return Err(AppError::new("follow_up"));
                }
                if let Some(flag) = &s.stop {
                    // A correction can arrive while the old worker still owns keys,
                    // the pointer, or a confirmation. Only its own successor can wait.
                    flag.store(true, Ordering::SeqCst);
                    (s, _) = self
                        .idle
                        .wait_timeout_while(s, Duration::from_secs(3), |s| {
                            s.stop.is_some() && s.tasks.last().is_some_and(matches)
                        })
                        .unwrap();
                    if s.stop.is_some() {
                        return Err(AppError::new("busy"));
                    }
                }
                // The wait released the lock. Permission can change mid-handoff.
                if previous < s.context_start {
                    return Err(AppError::new("follow_up"));
                }
                if mode == Mode::Drive && !s.drive_consent {
                    return Err(AppError::new("drive_gated"));
                }
                if mode == Mode::Drive && s.owner.is_none() {
                    return Err(AppError::new("drive_owner"));
                }
                let task = s
                    .tasks
                    .last()
                    .filter(|t| matches(t))
                    .ok_or_else(|| AppError::new("follow_up"))?;
                let request: String = task.text.chars().take(300).collect();
                let reply: String = s.overlay.say.as_deref().unwrap_or("").chars().take(300).collect();
                let turn = format!("Request ({:?}): {request}\nAssistant reply: {reply}", task.state);
                s.thread.push(turn);
                if s.thread.len() > 3 {
                    s.thread.remove(0);
                }
                Some(s.thread.join("\n"))
            } else {
                if s.stop.is_some() {
                    return Err(AppError::new("busy"));
                }
                s.thread.clear();
                None
            };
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
            });
            if s.tasks.len() > MAX_TASKS {
                s.tasks.remove(0);
            }
            s.overlay.begin_task();
            s.answers.clear();
            s.audio.clear();
            s.voice = text.is_none();
            (id, stop, context)
        };
        self.emit(id);
        self.emit_overlay();
        let this = self.clone();
        let text = text.map(str::to_string);
        let private = private.map(str::to_string);
        std::thread::spawn(move || this.run(id, text, mode, private, stop, context));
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

    fn run(
        &self,
        id: u64,
        text: Option<String>,
        mode: Mode,
        private: Option<String>,
        stop: Arc<AtomicBool>,
        context: Option<String>,
    ) {
        let result = self.run_session(id, text.as_deref(), mode, private.as_deref(), &stop, context);
        {
            let mut s = self.shared.lock().unwrap();
            let stopped = stop.load(Ordering::SeqCst);
            // The brain marks failed tasks stopped after explaining why.
            let result = match (result, &s.overlay.error) {
                (Err(reason), Some(detail)) if reason == "task stopped" => Err(detail.clone()),
                (result, _) => result,
            };
            let t = s.tasks.iter_mut().find(|t| t.id == id).expect("running task");
            match (&result, stopped) {
                (_, true) => t.state = TaskState::Stopped,
                (Ok(()), _) => t.state = TaskState::Done,
                (Err(e), _) if e == "task stopped" => t.state = TaskState::Stopped,
                (Err(e), _) => {
                    t.state = TaskState::Failed;
                    t.error = Some(e.clone());
                }
            }
            s.stop = None;
            self.idle.notify_all();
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
        self.emit(id);
        self.emit_overlay();
    }

    /// The consent question of a real run, shown on the confirm pill. Enter (a
    /// yes) comes back for Now, `n` for Cancel; no answer in two minutes, or a
    /// Stop, is no answer at all (the run then sends no frame).
    fn ask_consent(&self, question: &str) -> Option<String> {
        let shown = question
            .split(" No screen is sent before you accept.")
            .next()
            .unwrap_or(question)
            .chars()
            .take(400)
            .collect::<String>();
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
            std::thread::sleep(Duration::from_millis(100));
        };
        self.shared.lock().unwrap().overlay.apply(&UiEvent::ConfirmClosed {
            confirm_id: CONSENT_ID.into(),
            approved: answer == Some(true),
            reason: if answer.is_some() { "answered" } else { "timeout" },
        });
        self.emit_overlay();
        answer.map(|yes| if yes { "\n".to_string() } else { "n\n".to_string() })
    }

    fn name_voice_task(&self, id: u64, title: &str) {
        let named = {
            let mut s = self.shared.lock().unwrap();
            s.tasks
                .iter_mut()
                .find(|t| t.id == id && t.text.is_empty())
                .map(|t| t.text = title.to_string())
                .is_some()
        };
        if named {
            self.emit(id);
        }
    }

    fn emit_overlay(&self) {
        let m = self.shared.lock().unwrap().overlay.clone();
        self.sink.overlay_changed(&m);
    }

    fn run_session(
        &self,
        id: u64,
        text: Option<&str>,
        mode: Mode,
        private: Option<&str>,
        stop: &Arc<AtomicBool>,
        context: Option<String>,
    ) -> Result<(), String> {
        let mut prepared = self.factory.build(mode, private)?;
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
        // Real runs: the client core asks who receives the screen before the first frame and
        // keeps the answer in ~/.freefall/client-consent.json, as the command-line clients do.
        // Here the question goes to the confirm pill and the answer comes back from it.
        if self.factory.label() != "fake" {
            let me = self.clone();
            prepared.hooks.consent = Some(consent::Gate::new(
                consent::default_path(),
                false,
                Box::new(move |question: &str| me.ask_consent(question)),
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
            private: private.map(str::to_string),
            fake: false,
            seconds: self.cfg.seconds,
            yes: false,
        };
        let name = self.factory.client_name();
        let this = self.clone();
        let observer = self.clone();
        let stopped = stop.clone();
        let answers = self.clone();
        let ui = UiHooks {
            follow_up: context,
            observer: Some(Box::new(move |e: UiEvent| {
                match &e {
                    UiEvent::Say { text } => observer.sink.said(text),
                    UiEvent::Stopped => {
                        stopped.store(true, Ordering::SeqCst);
                        observer.sink.speech_stop();
                    }
                    // A spoken request has no text until the brain has heard it.
                    UiEvent::Task { title, .. } => observer.name_voice_task(id, title),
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

/// How long the UI waits for a finished task in tests.
pub const TEST_WAIT: Duration = Duration::from_secs(30);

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

    #[test]
    fn bad_input_is_refused_before_any_session() {
        let (b, _) = bridge("ws://127.0.0.1:1/v1/session");
        assert_eq!(b.ask("   ", "dry-run", None).unwrap_err().code, "empty");
        assert_eq!(b.ask("x", "guide", Some(" ")).unwrap_err().code, "pick_app");
        assert_eq!(b.voice_begin("background", None).unwrap_err().code, "pick_app");
        assert_eq!(b.voice_begin("dry-run", Some("")).unwrap_err().code, "pick_app");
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
    fn follow_up_is_bound_to_the_latest_task_and_scope() {
        let (b, _) = bridge("ws://10.0.0.2:8765/v1/session");
        let id = b.ask("hello", "guide", Some("Editor")).unwrap();
        wait_not_running(&b, id);
        for (mode, app, parent) in [
            ("guide", None, id),
            ("dry-run", Some("Editor"), id),
            ("guide", Some("Editor"), id + 1),
        ] {
            assert_eq!(b.follow_up("more", mode, app, parent).unwrap_err().code, "follow_up");
        }
        let next = b.follow_up("more", "guide", Some("Editor"), id).unwrap();
        wait_not_running(&b, next);
        b.forget_context();
        assert_eq!(
            b.follow_up("again", "guide", Some("Editor"), next).unwrap_err().code,
            "follow_up"
        );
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
    fn stopping_an_unknown_or_finished_task_does_nothing() {
        let (b, _) = bridge("ws://127.0.0.1:1/v1/session");
        assert!(!b.stop(99));
        let id = b.ask("hello", "dry-run", None).unwrap();
        wait_not_running(&b, id);
        assert!(!b.stop(id));
    }
}
