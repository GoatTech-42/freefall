//! One client session with the brain: send frames and element tables, run the
//! brain's commands through the mode gate, answer confirmations and queries.
//!
//! Defaults are the safe ones: dry-run mode (plan, post nothing), full-screen
//! capture unless the user picks Private mode, confirmations denied by a
//! client without UI, Esc twice stops everything.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};

use crate::backend::{AxAction, Backends, TypedCheck, may_have_worked};
use crate::lines::{self, Line};
use crate::media::{self, MediaKind};
use crate::owner;
use crate::plan::{self, Mapping};
use crate::privacy::{self, AxNode, CaptureScope, Focus, FrameGuard, Row, TargetBinding};
use crate::protocol::brain::AxFocus;
use crate::protocol::*;
use crate::safety::{self, ConfirmPolicy, Decision, InputArbiter, UserEvent, UserEventKind};
use crate::transport::{Incoming, Transport, deadline_after};
use crate::typed::without_typed_text;
use crate::ui::{AnswerSource, AudioMsg, AudioSource, ConfirmAnswer, DrawOp, UiEvent, UiObserver};

#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// `client` in session.create, e.g. "freefall-windows/0.2".
    pub client_name: String,
    pub mode: Mode,
    pub scope: CaptureScope,
    pub drive_consent: bool,
    pub confirm: ConfirmPolicy,
    /// `platform` in session.create (macos, windows, linux): the brain plans
    /// ctrl shortcuts on Windows and Linux. From the client name by default.
    pub platform: Option<String>,
    /// The token the launcher started the brain with. Set: `start` sends
    /// the owner proof and fails unless the brain proves the same token, so
    /// nothing is captured for a program that only holds the port.
    pub owner_token: Option<String>,
    /// The session streams Live: `live` goes in the capabilities.
    pub live: bool,
    /// The session plays the Live model's voice: `voice.out` too.
    pub voice_out: bool,
    /// Black out password manager windows in every frame (on by default;
    /// `--show-password-managers` turns it off).
    pub hide_password_managers: bool,
}

impl ClientConfig {
    pub fn new(client_name: &str) -> Self {
        ClientConfig {
            client_name: client_name.to_string(),
            mode: Mode::DryRun,
            scope: CaptureScope::FullScreen { display: 1 },
            drive_consent: false,
            confirm: ConfirmPolicy::Deny,
            platform: platform_of(client_name).map(str::to_string),
            owner_token: None,
            live: false,
            voice_out: false,
            hide_password_managers: true,
        }
    }
}

/// Asks the user about one confirmation; true only for an explicit yes.
pub type Confirmer = Box<dyn FnMut(&ConfirmRequest) -> bool>;
/// Opens an app, a folder or a URL by name (the OS shell); returns how.
pub type Opener = Box<dyn FnMut(&str) -> Result<String, String>>;

/// `start` with an owner token, when the brain did not prove it holds it.
pub const NOT_OURS: &str = "brain not verified: the program at the brain's address did not prove it is the brain \
     this launch started, so nothing was sent. Another program may hold the port; close Freefall and start it again";

/// The brain's close reason when it serves only the app that started it
/// (in the brain's server/__init__.py).
const OWNER_ONLY_REASON: &str = "serves only the app that started it";

/// Said instead of a bare close when another Freefall's brain holds the port.
pub const ANOTHER_FREEFALL: &str = "another Freefall is running, and its brain serves only the Freefall that started it, \
     so this run sent nothing. Close that Freefall first (on Windows, the \"Freefall brain\" window on the taskbar), \
     then start Freefall again";

fn closed(reason: Option<String>) -> String {
    match reason {
        Some(r) => format!("brain closed the session: {r}"),
        None => "brain closed the session".into(),
    }
}

/// A session refused because another Freefall started the brain gets the
/// plain words; any other error stays as it is.
fn another_freefall(error: String) -> String {
    if error.contains(OWNER_ONLY_REASON) {
        ANOTHER_FREEFALL.into()
    } else {
        error
    }
}

/// Drains the user's input since the last call (the OS monitor).
pub type UserMonitor = Box<dyn FnMut() -> Vec<UserEvent>>;

/// Names the planner and users give the apps the real set shares, by the
/// process name a session binds (`--private`): the planner writes
/// `open "Calculator"` for the `CalculatorApp` it sees. Only decides whether
/// an `open` names the app already shared; it never widens what is shared.
const APP_NAMES: [(&str, &[&str]); 25] = [
    ("win32calc", &["calculator", "calc", "calculatorapp"]),
    ("winword", &["word", "microsoft word"]),
    ("excel", &["microsoft excel"]),
    ("powerpnt", &["powerpoint", "microsoft powerpoint"]),
    ("onenote", &["microsoft onenote"]),
    ("outlook", &["microsoft outlook"]),
    ("olk", &["outlook", "microsoft outlook"]),
    ("ms-teams", &["teams", "microsoft teams"]),
    ("msedge", &["edge", "microsoft edge"]),
    ("mspaint", &["paint", "microsoft paint"]),
    ("taskmgr", &["task manager"]),
    ("snippingtool", &["snipping tool"]),
    ("code", &["vs code", "visual studio code"]),
    ("chrome", &["google chrome"]),
    ("firefox", &["mozilla firefox"]),
    ("whatsapp.root", &["whatsapp"]),
    ("vlc", &["vlc media player"]),
    // LibreOffice's windows belong to soffice.bin, whichever part is open.
    (
        "soffice.bin",
        &[
            "libreoffice",
            "libreoffice writer",
            "libreoffice calc",
            "libreoffice impress",
            "libreoffice draw",
            "soffice",
        ],
    ),
    ("calculatorapp", &["calculator", "calc", "calculatrice"]),
    (
        "systemsettings",
        &["settings", "windows settings", "paramètres", "parametres"],
    ),
    (
        "explorer",
        &[
            "file explorer",
            "windows explorer",
            "explorateur de fichiers",
            "explorateur",
        ],
    ),
    ("notepad", &["bloc-notes", "bloc notes"]),
    ("gnome-calculator", &["calculator"]),
    ("gnome-text-editor", &["text editor"]),
    ("nautilus", &["files"]),
];

/// Whether `open "name"` names the app bound as `target`.
fn names_app(name: &str, target: &str) -> bool {
    let norm = |s: &str| {
        // `--private C:\Windows\System32\notepad.exe` is the app `notepad`.
        let s = s.trim().rsplit(['\\', '/']).next().unwrap_or_default().to_lowercase();
        let s = s.strip_suffix(".exe").unwrap_or(&s).to_string();
        s.strip_prefix("the ").unwrap_or(&s).trim().to_string()
    };
    let (name, target) = (norm(name), norm(target));
    name == target
        || APP_NAMES
            .iter()
            .any(|(process, names)| *process == target && names.contains(&name.as_str()))
}

/// A key name as the planner reads it: Return or Space, under any alias.
fn submit_key(key: &str) -> Option<&'static str> {
    match key {
        "return" | "enter" | "ret" | "↩" => Some("return"),
        "space" | "spacebar" => Some("space"),
        _ => None,
    }
}

/// Lines whose keys go into the focused field: typing, Return with any
/// modifiers (Ctrl+Return can submit a form), Space with Shift at most
/// (Ctrl+Space and Win+Space are shortcuts), pressed or held.
fn into_focused_field(line: &Line) -> bool {
    match line {
        Line::Type { .. } => true,
        Line::Press { keys } => {
            keys.iter().any(|k| submit_key(k) == Some("return"))
                || (keys.iter().any(|k| submit_key(k) == Some("space"))
                    && keys.iter().all(|k| submit_key(k) == Some("space") || k == "shift"))
        }
        Line::Hold { key } => submit_key(key).is_some(),
        _ => false,
    }
}

/// Typed text that leaves the field (Tab, backtab, Escape or another control
/// character but a line break) and then types or presses more.
fn leaves_field_then_types(line: &Line) -> bool {
    let Line::Type { text } = line else {
        return false;
    };
    let breaks = ['\n', '\r'];
    match text
        .char_indices()
        .find(|(_, ch)| ch.is_control() && !breaks.contains(ch))
    {
        Some((i, ch)) => text[i + ch.len_utf8()..]
            .chars()
            .any(|c| breaks.contains(&c) || !c.is_control()),
        None => false,
    }
}

/// Frames a pointer line can still name. Frames go out up to 4 times a
/// second and a model can think for a minute, so a click planned on any of
/// these still maps (public #2741). Only a mapping is kept (about 40 bytes a
/// frame). In full-screen Drive mode the input backend checks that the window
/// and control under the point are still the ones of that frame before it
/// clicks (`Input::check_frame`); Private and Background mode stay on the
/// bound target (`Client::in_place`).
pub const KEEP_FRAMES: usize = 256;
/// Frames keys and text into a password field may still name: the newest 16,
/// as before KEEP_FRAMES was raised. Credentials are only typed against a
/// frame the user just saw.
pub const SECRET_KEEP_FRAMES: usize = 16;
/// Tables, kept as long: one goes out only when it changed.
const KEEP_TABLES: usize = 128;
/// The frame or table a line was planned on no longer matches the screen. The
/// brain waits for a new frame and plans again, in every mode; exactly this
/// text, so nothing is ever added to it.
const STALE: &str = "stale_target";
/// More than one control matches a numbered line. The brain has the model
/// click by position instead.
const AMBIGUOUS: &str = "ambiguous_element: more than one control here has this role, name and place";
/// The user took over or pressed Esc twice before the line ran.
const INTERRUPTED: &str = "bad_command: interrupted by the user";
/// Failed grabs in a row before the run ends with the reason. One is tried
/// again (a device reset, a window being redrawn); at one frame a second this
/// is about half a minute.
const MAX_CAPTURE_FAILURES: u32 = 30;
/// How long after a command a focus read is sent again: the brain counts a
/// `client.state` focus only once it arrives 1.2 s after a line that may
/// have moved focus (`FOCUS_REPORT_LAG_S` in server/dispatch.py), plus room
/// for the result to reach it.
pub const FOCUS_SETTLE: Duration = Duration::from_millis(1500);

const POINTER_REFUSAL_HINT: &str =
    "Background pointer input refused. Check that the requested point is inside the target window and unobstructed.";
const KEYBOARD_REFUSAL_HINT: &str = "Background keyboard/text input refused. Check that the target window is still open and the intended field is selected.";

struct InputRefusal {
    cmd_id: String,
    hint: &'static str,
}

/// A posted line's `observed` with its typed-text read-back (public #3454):
/// `verified: true` when a fresh read showed the text, `verified: false` and
/// `unverified: <reason>` when the text went out but nothing showed that it
/// arrived. Absent when the line typed nothing the backend reads back.
fn typed_observed(mut observed: Value, check: Option<TypedCheck>) -> Value {
    match check {
        Some(TypedCheck::Verified) => observed["verified"] = json!(true),
        Some(TypedCheck::Unverified(why)) => {
            observed["verified"] = json!(false);
            observed["unverified"] = json!(why);
        }
        None => {}
    }
    observed
}

/// The last note of a task a person can read: not the record of an instant
/// step nor the bare word the brain notes for an empty answer, no typed text, and never one long enough to be a page.
fn last_note(notes: &Value) -> Option<String> {
    const LONGEST: usize = 64 * 1024;
    let last = match notes {
        Value::Array(all) => all
            .iter()
            .rev()
            .find_map(|n| n.as_str().filter(|n| !n.trim().is_empty()))?,
        Value::String(one) => one,
        _ => return None,
    };
    let last = last.trim();
    let readable =
        !last.is_empty() && !last.starts_with("instant:") && last != "done" && last != "asked" && last.len() <= LONGEST;
    readable.then(|| without_typed_text(last))
}

/// Where the keys of a line would land (`Client::keys_land`).
#[derive(Default)]
struct KeysLand {
    /// In a password field, or that could not be ruled out.
    in_secret: bool,
    /// In another control than the one that had focus in the line's frame.
    elsewhere: bool,
}

/// When a frame's pixels were last on screen, on the session clock: `age`
/// before the grab at `grabbed` for a picture Windows drew then and handed
/// over now. It may be from before an input that was already acknowledged.
fn captured_at(grabbed: f64, age: Option<Duration>) -> f64 {
    age.map_or(grabbed, |a| (grabbed - a.as_secs_f64()).max(0.0))
}

/// Same role, names and place, within a pixel; and the same window when both
/// are known.
fn same_control(a: &AxElement, b: &AxElement) -> bool {
    let near = |a: i64, b: i64| (a - b).abs() <= 1;
    (&a.role, &a.title, &a.label, &a.placeholder, &a.id) == (&b.role, &b.title, &b.label, &b.placeholder, &b.id)
        && near(a.x, b.x)
        && near(a.y, b.y)
        && near(a.w, b.w)
        && near(a.h, b.h)
        && (a.window.is_none() || b.window.is_none() || a.window == b.window)
}

/// The live row a numbered line means. More than one match, now or in the
/// table it was planned on, is refused: nothing tells which was meant. A
/// control drawn as one inside the other counts once.
fn pick<'a>(planned: &Row, table: &[Row], now: &'a [Row]) -> Result<&'a Row, String> {
    fn matches<'a>(rows: &'a [Row], el: &AxElement) -> Vec<&'a Row> {
        let all: Vec<&Row> = rows.iter().filter(|r| same_control(&r.el, el)).collect();
        let inner = |r: &Row| all.iter().any(|o| o.holds(r));
        all.iter().copied().filter(|r| !inner(r)).collect()
    }
    match matches(now, &planned.el)[..] {
        [] => Err(STALE.into()),
        [row] if matches(table, &planned.el).len() <= 1 => Ok(row),
        _ => Err(AMBIGUOUS.into()),
    }
}

/// Whether a text field still holds what the table said. Line ends are
/// written in more than one way; a field that no longer says what it holds
/// proves nothing.
fn same_text(planned: &AxElement, live: &AxElement) -> bool {
    let text = |e: &AxElement| {
        let v = e
            .value
            .as_deref()
            .unwrap_or_default()
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        v.trim_end_matches('\n').to_string()
    };
    live.value.is_none() || text(planned) == text(live)
}

/// Only attribute refusals when the plan identifies exactly one input family.
fn refusal_hint(events: &[plan::PlannedEvent]) -> Option<&'static str> {
    let (mut pointer, mut keys) = (false, false);
    for e in events {
        match e {
            plan::PlannedEvent::MouseMove { .. }
            | plan::PlannedEvent::MouseDown { .. }
            | plan::PlannedEvent::MouseUp { .. }
            | plan::PlannedEvent::Scroll { .. } => pointer = true,
            plan::PlannedEvent::KeyDown { .. }
            | plan::PlannedEvent::KeyUp { .. }
            | plan::PlannedEvent::Unicode { .. } => keys = true,
            plan::PlannedEvent::Sleep { .. } => {}
        }
    }
    match (pointer, keys) {
        (true, false) => Some(POINTER_REFUSAL_HINT),
        (false, true) => Some(KEYBOARD_REFUSAL_HINT),
        _ => None,
    }
}

/// What is kept of a frame that was sent.
struct Sent {
    seq: u32,
    map: Mapping,
    /// Where its display was, and the target's windows in it (Private mode),
    /// both in global points.
    bounds: [f64; 4],
    keep: Vec<[f64; 4]>,
    /// What had keyboard focus in it, once that had settled. None: unknown.
    focus: Option<Focus>,
}

/// What is kept of an element table that was sent.
struct Table {
    id: String,
    /// The last frame it was right for.
    seq: u32,
    rows: Vec<Row>,
    /// Rows this client typed into since, and whether other input of its own
    /// went out: a field that changed then was not changed by the user.
    typed: Vec<u32>,
    acted: bool,
}

pub struct Client<T: Transport> {
    pub cfg: ClientConfig,
    t: T,
    b: Backends,
    started: Instant,
    ids: u64,
    pub session: Option<String>,
    seq: u32,
    frames: VecDeque<Sent>,
    /// Failed grabs in a row.
    capture_failures: u32,
    /// Only ax.query needs the mask, and it always uses the newest frame.
    last_keep: Option<Vec<[f64; 4]>>,
    guard: FrameGuard,
    tables: VecDeque<Table>,
    /// The gate-only rows (`privacy::gate_table`), the frame size and
    /// `truncated` of the last table sent: the same again, with the same
    /// rows, goes out as `unchanged`.
    last_table: Option<(Vec<AxElement>, [u32; 2], bool)>,
    /// Frames up to this one are from before the target's window went away:
    /// nothing planned on them runs any more.
    stale_through: u32,
    /// The task running now, and whether anything was said since it started.
    active_task: Option<Value>,
    answered: bool,
    /// The newest frame when this client last posted input or acted.
    acted_seq: u32,
    table_serial: u32,
    arbiter: InputArbiter,
    /// Successful Background actions not yet answered with a fresh frame (public #549).
    background_actions: u8,
    /// Commands not finished yet, the running one first.
    queue: VecDeque<WireCommand>,
    /// When the `wait` at the front of the queue is over.
    wake: Option<Instant>,
    /// Results not sent yet.
    finished: Vec<CommandResult>,
    stopped: bool,
    /// The OS user-input monitor (low-level hooks on Windows), polled between
    /// brain messages and before every command, so takeover and Esc twice
    /// fire while a batch runs.
    monitor: Option<UserMonitor>,
    /// The last pixel click this client posted, with the frame it was in:
    /// a password field under it has focus for the `type` after it.
    clicked: Option<((i64, i64), Mapping)>,
    /// The last element line acted on a password field (`focus #N`,
    /// `press #N`, a confirmed `type #N`).
    secure_focus: bool,
    /// Local-only notes (never sent to the brain or a model).
    pub log: Vec<String>,
    pub said: Vec<String>,
    pub labels: Vec<String>,
    pub results: Vec<CommandResult>,
    /// Local Windows diagnostics, kept separate from the session log and wire results.
    refusals: Vec<InputRefusal>,
    /// Asks the user about a confirmation (a launcher with UI, or a terminal
    /// with `--confirm ask`). None: `cfg.confirm` answers.
    confirmer: Option<Confirmer>,
    /// Plays `voice_out` frames (Live with speech on).
    speaker: Option<crate::voice::AudioSink>,
    /// The OS launcher for `open` lines (Drive only).
    opener: Option<Opener>,
    /// A UI's view of the session (labels, speech, drawings, confirmations).
    observer: Option<UiObserver>,
    answers: Option<AnswerSource>,
    /// Confirmations waiting for the user (policy Ask), with their deadline.
    pending: Vec<(String, Instant)>,
    /// Where the bound app's password fields were at the last element table (frame pixels).
    secure: Vec<[i64; 4]>,
    /// Push-to-talk audio from the app (voice sessions).
    audio: Option<AudioSource>,
    /// Sequence number of the next `audio_in` frame.
    audio_seq: u32,
    /// The last `audio*` error the brain reported (no speech heard, busy, ...).
    pub audio_error: Option<String>,
    /// The id of the last command this client ran (`ax_focus.after_cmd`).
    last_ran: Option<String>,
    /// When it ran, and whether the focus read since was sent once that long
    /// ago that the brain counts it (`FOCUS_SETTLE`).
    last_ran_at: Option<Instant>,
    focus_settled: bool,
    /// The `ax_focus` of the last `client.state` sent (None: none, as before
    /// the first report).
    reported_focus: Option<AxFocus>,
    /// What [`Client::keep_alive`] read and did not act on, oldest first;
    /// `pump` hands it over before reading the socket again.
    unread: VecDeque<Result<Incoming, String>>,
    /// The hold reported in `client.state` while the Private-mode target has
    /// no window on screen: the reason and since when (public #3401).
    frames_held: Option<(String, f64)>,
}

/// `frames_held` while the Private-mode target has no window on screen. X11
/// and Windows list a minimized window and one on another desktop alike.
pub const WINDOW_AWAY: &str = "the window is minimized or on another desktop";
/// `frames_held` while the shared display is unplugged or off.
pub const DISPLAY_AWAY: &str = "the shared display is not connected";

/// Messages `keep_alive` holds at most; past that it stops reading (TCP holds
/// the brain back) until `pump` catches up.
const KEEP_UNREAD: usize = 256;

impl<T: Transport> Client<T> {
    pub fn new(cfg: ClientConfig, t: T, b: Backends) -> Self {
        let guard = FrameGuard::new(&cfg.scope);
        Client {
            cfg,
            t,
            b,
            started: Instant::now(),
            ids: 0,
            session: None,
            seq: 0,
            frames: VecDeque::new(),
            capture_failures: 0,
            last_keep: None,
            guard,
            tables: VecDeque::new(),
            last_table: None,
            stale_through: 0,
            active_task: None,
            answered: false,
            acted_seq: 0,
            table_serial: 0,
            arbiter: InputArbiter::new(),
            background_actions: 0,
            queue: VecDeque::new(),
            wake: None,
            finished: Vec::new(),
            stopped: false,
            monitor: None,
            clicked: None,
            secure_focus: false,
            log: Vec::new(),
            said: Vec::new(),
            labels: Vec::new(),
            results: Vec::new(),
            refusals: Vec::new(),
            confirmer: None,
            speaker: None,
            opener: None,
            observer: None,
            answers: None,
            pending: Vec::new(),
            secure: Vec::new(),
            audio: None,
            audio_seq: 0,
            audio_error: None,
            last_ran: None,
            last_ran_at: None,
            focus_settled: true,
            reported_focus: None,
            unread: VecDeque::new(),
            frames_held: None,
        }
    }

    /// Read the brain socket for up to `timeout` without acting on anything:
    /// reading is what answers the brain's keepalive pings (the WebSocket
    /// library sends the pong on its next read). What arrives is held for
    /// `pump`, so a wait outside the session loop (the consent question) keeps
    /// the session open and acts on nothing before the user said yes. Stops
    /// reading once the brain closed or the socket failed.
    pub fn keep_alive(&mut self, timeout: Duration) {
        if self.unread.len() >= KEEP_UNREAD || matches!(self.unread.back(), Some(Ok(Incoming::Closed)) | Some(Err(_))) {
            return;
        }
        match self.t.recv(timeout) {
            Ok(None) => {}
            Ok(Some(m)) => self.unread.push_back(Ok(m)),
            Err(e) => self.unread.push_back(Err(e)),
        }
    }

    /// Let `open` lines launch apps, folders and URLs (Drive mode only).
    pub fn set_opener(&mut self, opener: Opener) {
        self.opener = Some(opener);
    }

    /// Ask the user about confirmations instead of answering from the policy.
    pub fn set_confirmer(&mut self, confirmer: Confirmer) {
        self.confirmer = Some(confirmer);
    }

    /// Play the Live model's voice here.
    pub fn set_speaker(&mut self, speaker: crate::voice::AudioSink) {
        self.speaker = Some(speaker);
    }

    /// Send microphone samples (PCM16, 24 kHz, mono) as one `audio_in` frame.
    pub fn send_audio(&mut self, samples: &[i16]) -> Result<(), String> {
        self.send_audio_bytes(&crate::voice::pcm_bytes(samples))
    }

    /// Send one chunk of 24 kHz mono PCM16 (little endian) as `audio_in`.
    pub fn send_audio_bytes(&mut self, pcm: &[u8]) -> Result<(), String> {
        if pcm.is_empty() || self.stopped {
            return Ok(());
        }
        self.audio_seq = self.audio_seq.wrapping_add(1);
        let frame = media::encode(MediaKind::AudioIn, self.now(), self.audio_seq, pcm);
        self.t.send_binary(frame)
    }

    /// The push to talk is over: the brain transcribes what it got and starts the task.
    pub fn end_audio(&mut self) -> Result<(), String> {
        if self.stopped {
            return Ok(());
        }
        self.audio_error = None;
        self.send(ev::INPUT_AUDIO_END, &json!({}))
    }

    /// Start Live with `provider` (None: the brain's choice); `speak` plays its voice.
    pub fn live_start(&mut self, provider: Option<String>, speak: bool) -> Result<(), String> {
        self.send(
            ev::LIVE_START,
            &LiveStart {
                provider,
                speak: speak.then_some(true),
            },
        )
    }

    pub fn live_stop(&mut self) -> Result<(), String> {
        self.send(ev::LIVE_STOP, &json!({}))
    }

    pub fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    pub fn stopped(&self) -> bool {
        self.stopped
    }

    /// Why everything stopped: Esc pressed twice, or the input monitor stopped.
    pub fn stop_reason(&self) -> Option<&str> {
        self.arbiter.kill.reason()
    }

    /// The app this session shares has ended (its pid may be another's now).
    pub fn app_closed(&self) -> bool {
        self.binding()
            .is_some_and(|t| self.b.probe.start_time(t.pid) != Some(t.start_time))
    }

    /// The app this session shares had no window on screen at the last capture.
    pub fn app_hidden(&self) -> bool {
        self.frames_held.is_some()
    }

    fn record_action(&mut self) {
        if self.cfg.mode == Mode::Background {
            self.background_actions = self.background_actions.saturating_add(1);
        }
    }

    /// Successful Background actions since the last call, including those
    /// before a refusal (public #549: each gets a fresh frame).
    pub(crate) fn take_background_actions(&mut self) -> u8 {
        std::mem::take(&mut self.background_actions)
    }

    fn send(&mut self, kind: &str, data: &impl Serialize) -> Result<(), String> {
        self.ids += 1;
        let text = encode(kind, self.session.as_deref(), self.now(), self.ids, data);
        self.t.send_text(text)
    }

    fn binding(&self) -> Option<TargetBinding> {
        self.cfg.scope.binding()
    }

    /// Send `session.create` and wait for `session.created`.
    pub fn start(&mut self, timeout: Duration) -> Result<SessionCreated, String> {
        let mut modes = vec![Mode::DryRun];
        if self.cfg.mode != Mode::DryRun {
            modes.push(self.cfg.mode);
        }
        let target_app = match &self.cfg.scope {
            CaptureScope::Private { name, .. } => Some(name.clone()),
            CaptureScope::FullScreen { .. } => None,
        };
        let mut capabilities = vec![CAPABILITIES[0].to_string()];
        if target_app.is_some() {
            capabilities.push(CAPABILITIES[1].to_string()); // element tables need a bound target
        }
        if self.cfg.live {
            capabilities.push(CAP_LIVE.to_string());
            if self.cfg.voice_out {
                capabilities.push(CAP_VOICE_OUT.to_string());
            }
        }
        // The brain uses the first display until the frame metadata arrives.
        let mut displays = self.b.capture.displays();
        if self.cfg.platform.as_deref() == Some("windows")
            && let CaptureScope::Private { display, .. } = self.cfg.scope
            && let Some(index) = displays.iter().position(|d| d.id == display)
        {
            displays[..=index].rotate_right(1);
        }
        let mut create = SessionCreate {
            client: self.cfg.client_name.clone(),
            displays,
            modes,
            mode: self.cfg.mode,
            input_backend: if self.cfg.mode.posts_nothing() {
                "dry-run".into()
            } else {
                self.b.input.name().into()
            },
            target_app,
            capabilities,
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
            platform: self.cfg.platform.clone(),
            owner_nonce: None,
            owner_proof: None,
        };
        let mut expected = None;
        if let Some(token) = &self.cfg.owner_token {
            let nonce = owner::random_hex()?;
            create.owner_proof = Some(owner::proof(token, owner::Role::App, &nonce));
            expected = Some(owner::proof(token, owner::Role::Brain, &nonce));
            create.owner_nonce = Some(nonce);
        }
        self.send(ev::SESSION_CREATE, &create)?;
        // No arithmetic that can panic (public #3210): a huge timeout does
        // not overflow the deadline, and the time left is zero, not a panic,
        // when the deadline passes between the check and the subtraction.
        let deadline = deadline_after(timeout);
        let left = || deadline.saturating_duration_since(Instant::now());
        let Some(expected) = expected else {
            while Instant::now() < deadline {
                let event = self.pump(left()).map_err(another_freefall)?;
                if let Some(BrainEvent::SessionCreated(c)) = event {
                    return Ok(c);
                }
            }
            return Err("no session.created from the brain".into());
        };
        // Until the brain proves the token, nothing it sends is acted on:
        // only session.created is read and every other event is dropped (no
        // command runs, no element table or confirmation reply goes out), as
        // in the Mac app. A brain started with a token closes a session that
        // does not prove it; one that does not answer is no more ours.
        while Instant::now() < deadline {
            let text = match self.t.recv(left()) {
                Ok(None) | Ok(Some(Incoming::Binary(_))) => continue,
                Ok(Some(Incoming::Text(t))) => t,
                Ok(Some(Incoming::Closed)) => {
                    let why = closed(self.t.close_reason());
                    return Err(another_freefall(format!("{NOT_OURS} ({why})")));
                }
                Err(e) => return Err(format!("{NOT_OURS} ({e})")),
            };
            let Ok(BrainEvent::SessionCreated(c)) = BrainEvent::parse(&text) else {
                continue;
            };
            if !c.owner_proof.as_deref().is_some_and(|p| owner::matches(p, &expected)) {
                return Err(NOT_OURS.into());
            }
            self.handle(&BrainEvent::SessionCreated(c.clone()))?;
            return Ok(c);
        }
        Err(format!("{NOT_OURS} (no session.created from the brain)"))
    }

    /// Nothing once the user stopped: the brain already has the stop, so the
    /// request would start a new task after it.
    pub fn send_text(&mut self, text: &str) -> Result<(), String> {
        if self.stopped {
            return Ok(());
        }
        self.send(ev::INPUT_TEXT_APPEND, &json!({ "text": text }))
    }

    /// Capture and send one frame if the scope allows it, then the target's
    /// element table (Private mode). Returns whether a frame was sent.
    pub fn capture_once(&mut self) -> Result<bool, String> {
        if self.stopped || self.guard.tripped().is_some() {
            return Ok(false);
        }
        if self.t.behind() {
            self.log.push("no frame: the brain has not read the last one".into());
            return Ok(false);
        }
        // Live layout first (#748): bounds, windows and input must agree
        // with the OS right now, not with startup coordinates.
        self.b.capture.refresh();
        if let Some(why) = self.b.capture.screen_away() {
            self.log.push(format!("no frame: {why}"));
            self.hold_frames(why)?;
            return Ok(false);
        }
        let display = self.cfg.scope.display();
        let Some(bounds) = self.b.capture.display_bounds(display) else {
            return self.no_display(display);
        };
        // Only Private mode looks at the windows; listing them costs a walk
        // over every window on the desktop.
        let windows = match self.cfg.scope {
            CaptureScope::Private { .. } => self.b.capture.windows(),
            CaptureScope::FullScreen { .. } => Vec::new(),
        };
        let mut plan = match privacy::plan_capture(&self.cfg.scope, bounds, &windows) {
            Ok(p) => p,
            Err(why) => {
                self.log.push(format!("no frame: {why:?}"));
                // Tell the brain at once: its last picture is old now. Its
                // settle waits 1.5 s after an action and the next turn
                // starts right after, so a later report came too late for
                // a window minimized just after a press (public #3401).
                self.hold_frames(WINDOW_AWAY)?;
                return Ok(false);
            }
        };
        if self.cfg.hide_password_managers {
            // Read before the grab; the backend reads again after it (CapturePlan::hidden_after_grab).
            plan.hide = privacy::hidden_rects(
                &self.b.capture.password_manager_windows_for(plan.target_pid),
                plan.region,
            );
            plan.hide_password_managers = true;
        }
        // Commands run in this same loop, so every input acknowledged so far
        // was posted before this instant and none during the grab.
        let grabbed = self.now();
        let grab = self.b.capture.grab(display, &plan);
        self.log.extend(self.b.capture.notes());
        let frame = match grab {
            Ok(frame) => frame,
            Err(why) => {
                // The monitor can go between the layout read above and the grab.
                self.b.capture.refresh();
                if self.b.capture.display_bounds(display).is_none() {
                    return self.no_display(display);
                }
                self.log.push(format!("no frame: {why}"));
                self.capture_failures += 1;
                if self.capture_failures >= MAX_CAPTURE_FAILURES {
                    return Err(format!("capture failed {MAX_CAPTURE_FAILURES} times in a row: {why}"));
                }
                return Ok(false);
            }
        };
        self.capture_failures = 0;
        let captured = captured_at(grabbed, frame.age);
        // A stop or a takeover during the grab is reported here, and the brain
        // takes a frame that arrives after that notice as a newer screen. This
        // one is older, so it is dropped.
        if self.poll_user()? != Decision::Ignore {
            return Ok(false);
        }
        if !self.guard.allow(frame.owner, self.b.probe.as_ref()) {
            self.log
                .push(format!("capture stopped: {}", self.guard.tripped().unwrap_or("guard")));
            self.stale_through = self.seq;
            self.release_input();
            return Ok(false);
        }
        if self.frames_held.take().is_some() {
            // The clear goes out before the frame: the brain counts only
            // frames that arrive after it as fresh.
            let held = self.b.input.held();
            self.send_state(held, Point { x: 0.0, y: 0.0 }, None)?;
        }
        self.seq += 1;
        let seq = self.seq;
        let size = [frame.width, frame.height];
        self.t
            .send_binary(media::encode(MediaKind::ScreenFrame, self.now(), seq, &frame.jpeg))?;
        let private = plan.keep.is_some();
        let meta = FrameMeta {
            seq,
            width: frame.width,
            height: frame.height,
            display,
            scale: frame.width as f64 / plan.region[2],
            changed_rect: None,
            region: private.then_some(plan.region),
            windows: plan.windows,
            captured: Some(captured),
        };
        self.send(ev::FRAME_META, &meta)?;
        self.frames.push_back(Sent {
            seq,
            map: Mapping {
                region: plan.region,
                frame: size,
            },
            bounds,
            keep: plan.keep.clone().unwrap_or_default(),
            focus: None,
        });
        self.last_keep = plan.keep;
        while self.frames.len() > KEEP_FRAMES {
            self.frames.pop_front();
        }
        if self.checks_frame_layout() {
            let oldest = self.frames.front().map_or(seq, |s| s.seq);
            self.b.input.frame_sent(seq, oldest);
        }
        if let Some(target) = self.binding() {
            self.send_table(target, seq, plan.region, size)?;
        }
        Ok(true)
    }

    /// No frame can be sent for now. The brain hears it once; what it planned
    /// so far was for a screen that is gone, and nothing stays held down with
    /// no picture to watch it on.
    fn hold_frames(&mut self, why: &str) -> Result<(), String> {
        if self.frames_held.as_ref().is_some_and(|(w, _)| w == why) {
            return Ok(());
        }
        self.stale_through = self.seq;
        self.release_input();
        self.frames_held = Some((why.into(), self.now()));
        let held = self.b.input.held();
        self.send_state(held, Point { x: 0.0, y: 0.0 }, None)
    }

    /// The shared display is not there. Unplugged during a run (or a laptop
    /// lid closed) is a pause: it can come back. One that never was there is
    /// a wrong choice and ends the run, as before.
    fn no_display(&mut self, display: u32) -> Result<bool, String> {
        if self.seq == 0 {
            return Err("unknown display".into());
        }
        self.log.push(format!("no frame: display {display} is not connected"));
        self.hold_frames(DISPLAY_AWAY)?;
        Ok(false)
    }

    fn send_table(&mut self, target: TargetBinding, seq: u32, region: [f64; 4], size: [u32; 2]) -> Result<(), String> {
        let tree = self.b.ax.tree(target, region, size);
        if self.stopped_during_read()? {
            return Ok(());
        }
        let (rows, truncated, offscreen) = match tree {
            Ok(tree) => {
                self.secure = privacy::secure_rects(&tree, target);
                self.report_focus(&tree, target)?;
                // Focus can still be on its way after a line of this client:
                // only a settled one is worth comparing with later.
                if self.last_ran_at.is_none_or(|t| t.elapsed() >= FOCUS_SETTLE)
                    && let Some(sent) = self.frames.back_mut()
                {
                    sent.focus = privacy::focus_of(&tree, target);
                }
                let (rows, more) = privacy::table_rows(&tree, target, size);
                let elements: Vec<AxElement> = rows.iter().map(|r| r.el.clone()).collect();
                let offscreen = privacy::gate_table(&tree, target, size, &elements);
                // Cut short either way: by the table's limit or by the read's own.
                (rows, more || self.b.ax.cut_short(), offscreen)
            }
            // A busy app that did not answer in time does not end the run. This
            // frame gets an empty table marked as cut short, which proves
            // nothing to the brain; the old one could name controls that are
            // gone. The password fields stay as last seen.
            Err(why) => {
                self.log.push(format!("no table: {why}"));
                self.last_table = None;
                self.report_focus(&[], target)?;
                (Vec::new(), true, Vec::new())
            }
        };
        let gate = (offscreen.clone(), size, truncated);
        if self.last_table.as_ref() == Some(&gate)
            && let Some(last) = self.tables.back_mut()
            && last.rows.len() == rows.len()
            && last.rows.iter().zip(&rows).all(|(a, b)| a.unchanged(b))
        {
            (last.seq, last.rows, last.acted) = (seq, rows, false);
            last.typed.clear();
            let table = last.id.clone();
            return self.send(
                ev::AX_ELEMENTS,
                &AxElements {
                    table,
                    frame_seq: seq,
                    frame: size,
                    app: None,
                    covered: None,
                    elements: None,
                    truncated: None,
                    unchanged: Some(true),
                    offscreen: None,
                    read_t: None,
                    menu_bar: None,
                },
            );
        }
        let elements: Vec<AxElement> = rows.iter().map(|r| r.el.clone()).collect();
        self.table_serial += 1;
        let table = format!("t{}", self.table_serial);
        self.tables.push_back(Table {
            id: table.clone(),
            seq,
            rows,
            typed: Vec::new(),
            acted: false,
        });
        while self.tables.len() > KEEP_TABLES {
            self.tables.pop_front();
        }
        self.last_table = Some(gate);
        self.send(
            ev::AX_ELEMENTS,
            &AxElements {
                table,
                frame_seq: seq,
                frame: size,
                app: None,
                covered: None,
                elements: Some(elements),
                truncated: truncated.then_some(true),
                unchanged: None,
                offscreen: (!offscreen.is_empty()).then_some(offscreen),
                // Not stamped here: the brain then pairs as before.
                read_t: None,
                menu_bar: None,
            },
        )
    }

    /// Receive and handle at most one message, and carry on after a `wait`
    /// that is over. Returns early when a `wait` ends before `timeout`.
    pub fn pump(&mut self, timeout: Duration) -> Result<Option<BrainEvent>, String> {
        self.poll_confirms()?;
        self.poll_audio()?;
        let left = |t: Instant| t.saturating_duration_since(Instant::now());
        let timeout = self.wake.map_or(timeout, |t| timeout.min(left(t)));
        let incoming = match self.unread.pop_front() {
            Some(unread) => Some(unread?),
            None => self.t.recv(timeout)?,
        };
        let text = match incoming {
            // Only when nothing has arrived: a stop already sent comes first.
            None => return self.run_queue().map(|_| None),
            Some(Incoming::Binary(frame)) => {
                // The Live model's voice: played when this session asked for it, dropped otherwise.
                if let Ok((MediaKind::VoiceOut, _, _, pcm)) = media::decode(&frame)
                    && let Some(play) = self.speaker.as_mut()
                    && !self.stopped
                {
                    play(pcm);
                }
                return Ok(None);
            }
            Some(Incoming::Closed) => return Err(closed(self.t.close_reason())),
            Some(Incoming::Text(t)) => t,
        };
        let Ok(event) = BrainEvent::parse(&text) else {
            // One event this client cannot read is dropped, as in the Mac app.
            // Its kind only: the parser's words can quote what was in it.
            let kind = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| Some(v.get("type")?.as_str()?.chars().take(60).collect::<String>()));
            self.log
                .push(format!("bad event: {}", kind.as_deref().unwrap_or("not a message")));
            return Ok(None);
        };
        self.handle(&event)?;
        Ok(Some(event))
    }

    fn handle(&mut self, event: &BrainEvent) -> Result<(), String> {
        match event {
            BrainEvent::SessionCreated(c) => self.session = Some(c.session.clone()),
            BrainEvent::Label(l) => {
                if matches!(l.label.as_str(), "Paused" | "Listening") {
                    // The task ended. As on macOS, what is left never runs and
                    // nothing stays held; the brain forgets its holds here too.
                    self.queue.clear();
                    self.wake = None;
                    self.release_input();
                }
                self.labels.push(l.label.clone());
                self.notify(UiEvent::Label {
                    label: l.label.clone(),
                    detail: l.detail.clone(),
                });
            }
            BrainEvent::Say(s) => {
                self.answered |= !s.text.trim().is_empty();
                self.said.push(s.text.clone());
                self.notify(UiEvent::Say { text: s.text.clone() });
            }
            BrainEvent::Error(e) => {
                if e.code.starts_with("audio") {
                    self.audio_error = Some(e.message.clone());
                }
                self.log
                    .push(without_typed_text(&format!("brain error {}: {}", e.code, e.message)));
                self.notify(UiEvent::Error {
                    code: e.code.clone(),
                    message: e.message.clone(),
                });
            }
            BrainEvent::Commands(c) => {
                self.queue.extend(c.cmds.iter().cloned());
                self.run_queue()?;
            }
            BrainEvent::ConfirmRequest(r) if self.cfg.confirm == ConfirmPolicy::Ask && !self.stopped => {
                // The user decides: no reply until answered; no answer is a denial.
                let wait = Duration::try_from_secs_f64(r.countdown_s.clamp(0.0, 600.0)).unwrap_or(Duration::ZERO);
                self.pending.push((r.confirm_id.clone(), Instant::now() + wait));
                self.log
                    .push(without_typed_text(&format!("confirm asked: {}", r.summary)));
                self.notify(UiEvent::Confirm {
                    confirm_id: r.confirm_id.clone(),
                    summary: r.summary.clone(),
                    countdown_s: r.countdown_s,
                });
            }
            BrainEvent::ConfirmRequest(r) => {
                let approved = !self.stopped
                    && match self.confirmer.as_mut() {
                        Some(ask) => ask(r),
                        None => self.cfg.confirm == ConfirmPolicy::Approve,
                    };
                // The summary is the line asked about: a typed value prints as its length.
                self.log
                    .push(without_typed_text(&format!("confirm {:?}: {}", approved, r.summary)));
                self.send(
                    ev::CONFIRM_REPLY,
                    &ConfirmReply {
                        confirm_id: r.confirm_id.clone(),
                        approved,
                    },
                )?;
            }
            BrainEvent::AxQuery(q) => {
                // Only the bound target's elements; without one, nothing (no other app is read).
                // A read that failed or left something out is not an app
                // without that control: the brain is told which it was.
                let (elements, partial, frame, windows) =
                    match (self.binding(), self.frames.back().map(|sent| sent.map)) {
                        (Some(target), Some(m)) => {
                            let tree = self.b.ax.tree(target, m.region, m.frame);
                            if self.stopped_during_read()? {
                                return Ok(());
                            }
                            let windows = self
                                .last_keep
                                .as_ref()
                                .map(|rects| rects.iter().map(|&r| m.mask_rect(r)).collect());
                            let (elements, partial) = match tree {
                                Ok(tree) => {
                                    let (elements, more) = privacy::element_table(&tree, target, m.frame);
                                    (elements, more || self.b.ax.cut_short())
                                }
                                Err(why) => {
                                    self.log.push(format!("no elements: {why}"));
                                    (Vec::new(), true)
                                }
                            };
                            (elements, partial, Some(m.frame), windows)
                        }
                        _ => (Vec::new(), false, None, None),
                    };
                let app = match &self.cfg.scope {
                    CaptureScope::Private { name, .. } => Some(name.clone()),
                    CaptureScope::FullScreen { .. } => None,
                };
                self.send(
                    ev::AX_RESULT,
                    &AxResult {
                        query_id: q.query_id.clone(),
                        app,
                        elements,
                        truncated: partial.then_some(true),
                        frame,
                        windows,
                        table: None,
                    },
                )?;
            }
            BrainEvent::TaskUpdated(t) => {
                let note = self.closing_note(t);
                self.notify(UiEvent::Task {
                    state: t.state.clone(),
                    title: t.title.clone(),
                    note,
                });
            }
            BrainEvent::LiveState(_) | BrainEvent::LiveTranscript(_) | BrainEvent::Other(_) => {}
        }
        Ok(())
    }

    /// The answer of a task that ended without saying anything: a model can
    /// put it in the note of its last step only, and the user would see "done"
    /// and no answer. Once per task, and never when something was said.
    fn closing_note(&mut self, t: &TaskUpdated) -> Option<String> {
        if !matches!(t.state.as_str(), "done" | "stopped") {
            if t.state == "active" && self.active_task.as_ref() != Some(&t.task_id) {
                self.active_task = Some(t.task_id.clone());
                self.answered = false;
            }
            return None;
        }
        // Only the task seen running: an old one is sent again when a note of
        // it changes, and a queued one that never ran has no answer. A stopped
        // one ends with the reason, which the brain says or reports itself.
        self.active_task.take_if(|id| *id == t.task_id)?;
        if self.answered || t.state != "done" {
            return None;
        }
        last_note(&t.notes)
    }

    /// A UI's view of the session. Events are delivered on the session's thread.
    pub fn set_observer(&mut self, observer: UiObserver) {
        self.observer = Some(observer);
    }

    /// Where the user's answers to confirmations (policy Ask) come from.
    pub fn set_answer_source(&mut self, source: AnswerSource) {
        self.answers = Some(source);
    }

    /// Where push-to-talk audio comes from (a voice session).
    pub fn set_audio_source(&mut self, source: AudioSource) {
        self.audio = Some(source);
    }

    fn poll_audio(&mut self) -> Result<(), String> {
        let msgs = match self.audio.as_mut() {
            Some(a) => a(),
            None => return Ok(()),
        };
        for m in msgs {
            match m {
                AudioMsg::Chunk(c) => self.send_audio_bytes(&c)?,
                AudioMsg::End => self.end_audio()?,
            }
        }
        Ok(())
    }

    fn notify(&mut self, e: UiEvent) {
        if let Some(o) = self.observer.as_mut() {
            o(e);
        }
    }

    /// Reply for a confirmation and tell the UI it is over.
    fn close_confirm(&mut self, id: &str, approved: bool, reason: &'static str) -> Result<(), String> {
        self.pending.retain(|(p, _)| p != id);
        self.send(
            ev::CONFIRM_REPLY,
            &ConfirmReply {
                confirm_id: id.to_string(),
                approved,
            },
        )?;
        self.notify(UiEvent::ConfirmClosed {
            confirm_id: id.to_string(),
            approved,
            reason,
        });
        Ok(())
    }

    /// Apply the user's answers; a deadline that passed, or a stop, denies.
    fn poll_confirms(&mut self) -> Result<(), String> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let answers: Vec<ConfirmAnswer> = self.answers.as_mut().map(|a| a()).unwrap_or_default();
        for a in answers {
            // Only a confirmation that is open; an unknown id is ignored.
            if self.pending.iter().any(|(id, _)| *id == a.confirm_id) {
                let approved = a.approved && !self.stopped;
                self.close_confirm(
                    &a.confirm_id,
                    approved,
                    if self.stopped { "stopped" } else { "answered" },
                )?;
            }
        }
        let now = Instant::now();
        let late: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, d)| *d <= now)
            .map(|(id, _)| id.clone())
            .collect();
        for id in late {
            self.close_confirm(&id, false, "timeout")?;
        }
        Ok(())
    }

    fn deny_pending(&mut self) -> Result<(), String> {
        let ids: Vec<String> = self.pending.iter().map(|(id, _)| id.clone()).collect();
        for id in ids {
            self.close_confirm(&id, false, "stopped")?;
        }
        Ok(())
    }

    /// A drawing line in display-local points. The frame the line refers to
    /// gives the scale; `clear` needs none.
    fn draw_op(&self, c: &WireCommand, d: &lines::Draw) -> Result<DrawOp, String> {
        use lines::Draw;
        if matches!(d, Draw::Clear) {
            return Ok(DrawOp::Clear);
        }
        let seq = c.frame_seq.or(c.seq).ok_or("no_frame_mapping")?;
        let m = self.sent(seq).ok_or("no_frame_mapping")?.map;
        // Never draw over a password field (the model must not mark it, and a
        // mark must not cover what the user types there).
        let [bx, by, bw, bh] = draw_bounds(d);
        if self
            .secure
            .iter()
            .any(|r| bx < r[0] + r[2] && r[0] < bx + bw && by < r[1] + r[3] && r[1] < by + bh)
        {
            return Err("bad_command: not drawn: it would cover a password field".into());
        }
        let origin = self
            .b
            .capture
            .display_bounds(self.cfg.scope.display())
            .map_or([0.0, 0.0], |b| [b[0], b[1]]);
        let pt = |x: i64, y: i64| -> Result<(f64, f64), String> {
            let (gx, gy) = m.to_global(x, y)?;
            Ok((gx - origin[0], gy - origin[1]))
        };
        let (sx, sy) = (m.region[2] / m.frame[0] as f64, m.region[3] / m.frame[1] as f64);
        Ok(match d {
            Draw::Circle { x, y, r, label } => {
                let (x, y) = pt(*x, *y)?;
                DrawOp::Circle {
                    x,
                    y,
                    r: *r as f64 * sx,
                    label: label.clone(),
                }
            }
            Draw::Arrow { x1, y1, x2, y2, label } => {
                let (x1, y1) = pt(*x1, *y1)?;
                let (x2, y2) = pt(*x2, *y2)?;
                DrawOp::Arrow {
                    x1,
                    y1,
                    x2,
                    y2,
                    label: label.clone(),
                }
            }
            Draw::Highlight { x, y, w, h, label } => {
                // Top-left of the pixel box, not the centre of its first pixel.
                let (cx, cy) = pt(*x, *y)?;
                DrawOp::Highlight {
                    x: cx - 0.5 * sx,
                    y: cy - 0.5 * sy,
                    w: *w as f64 * sx,
                    h: *h as f64 * sy,
                    label: label.clone(),
                }
            }
            Draw::Point { x, y, label } => {
                let (x, y) = pt(*x, *y)?;
                DrawOp::Point {
                    x,
                    y,
                    label: label.clone(),
                }
            }
            Draw::Clear => DrawOp::Clear,
        })
    }

    /// Run queued commands up to a `wait` that is not over, and send their
    /// results. It never sleeps: frames, queries and stop go on meanwhile.
    fn run_queue(&mut self) -> Result<(), String> {
        while let Some(c) = self.queue.front().cloned() {
            // The user moves first: a takeover or Esc twice since the last
            // command NACKs the rest, which then never run.
            if self.poll_user()? != Decision::Ignore {
                break;
            }
            if let Ok(Line::Wait { ms }) = lines::parse(&c.line)
                && !self.stopped
            {
                let now = Instant::now();
                if now < *self.wake.get_or_insert(now + Duration::from_millis(ms)) {
                    break;
                }
                self.wake = None;
            }
            let result = self.execute(&c);
            if self.queue.is_empty() {
                // The user stopped it while it read the screen: every queued
                // line is answered already, this one too (`on_user_event`).
                break;
            }
            self.finished.push(result);
            self.queue.pop_front();
        }
        self.send_results()
    }

    fn send_results(&mut self) -> Result<(), String> {
        if self.finished.is_empty() {
            return Ok(());
        }
        let results = std::mem::take(&mut self.finished);
        self.results.extend(results.iter().cloned());
        self.send(ev::COMMAND_RESULTS, &CommandResults { results })
    }

    fn execute(&mut self, c: &WireCommand) -> CommandResult {
        let outcome = self.run(c);
        self.last_ran = Some(c.cmd_id.clone());
        self.last_ran_at = Some(Instant::now());
        self.focus_settled = false;
        let at = self.now();
        match outcome {
            Ok(observed) => CommandResult {
                cmd_id: c.cmd_id.clone(),
                ok: true,
                at,
                error: None,
                observed: Some(observed),
            },
            Err(error) => CommandResult {
                cmd_id: c.cmd_id.clone(),
                ok: false,
                at,
                error: Some(error),
                observed: None,
            },
        }
    }

    fn run(&mut self, c: &WireCommand) -> Result<Value, String> {
        if self.stopped {
            return Err("bad_command: stopped by the user".into());
        }
        let mut line = lines::parse(&c.line).map_err(|e| format!("bad_command: {e}"))?;
        if lines::releases_any_button(&c.line)
            && let Some(key) = self.b.input.held().into_iter().find(|h| h.starts_with("mouse_"))
        {
            // The parser reads it as the left button. The brain means the one
            // it holds: letting go of another leaves the drag going.
            line = Line::Release { key };
        }
        if let Line::Draw(d) = &line {
            // Drawings are allowed in every mode and never post input.
            let op = self.draw_op(c, d).map_err(|e| {
                if e.starts_with("bad_command") {
                    e
                } else {
                    format!("bad_command: {e}")
                }
            })?;
            self.notify(UiEvent::Draw { op });
            return Ok(json!({ "via": "overlay" }));
        }
        if !line.posts_input() {
            return Ok(json!({ "via": "noop" }));
        }
        let target = self.binding();
        safety::check_mode(self.cfg.mode, c.mode, self.cfg.drive_consent, target.is_some())?;
        let named = c.frame_seq.or(c.seq);
        eprintln!(
            "diag cmd: {:?} named={named:?} frames={:?}..{:?} confirmed={:?}",
            c.line,
            self.frames.front().map(|s| s.seq),
            self.frames.back().map(|s| s.seq),
            c.confirmed,
        );
        let lets_go = matches!(&line, Line::Release { .. });
        if self.cfg.mode != Mode::DryRun
            && !lets_go
            && !line.is_element()
            && !matches!(line, Line::Open { .. })
            && named.is_some_and(|seq| seq <= self.stale_through)
        {
            // Planned before the window (or the display) went away. It may be
            // back in the same place with something else in it.
            return Err(STALE.into());
        }
        if line.is_element() {
            return self.run_element(c, &line);
        }
        if matches!(&line, Line::Release { key } if key == "all") {
            if self.cfg.mode == Mode::DryRun {
                return Ok(json!({ "via": "dry-run", "planned": ["release all"] }));
            }
            // The brain's own `release all` ends a drag where the pointer is.
            let released = self.release(false);
            return Ok(json!({ "via": "hid-events", "released": released }));
        }
        if let Line::Open { target } = &line {
            return self.open(target);
        }
        let mapping = if plan::needs_mapping(&line) {
            let seq = named.ok_or("no_frame_mapping")?;
            Some(self.sent(seq).ok_or("no_frame_mapping")?.map)
        } else {
            None
        };
        let events = match mapping {
            Some(mapping) => plan::plan(&line, &mapping)?,
            None => plan::plan_unmapped(&line)?,
        };
        if self.cfg.mode == Mode::DryRun {
            let planned: Vec<String> = events.iter().map(ToString::to_string).collect();
            return Ok(json!({ "via": "dry-run", "planned": planned }));
        }
        let mut has_read = false;
        if mapping.is_some()
            && let Some(seq) = named
        {
            has_read = true;
            if !self.in_place(seq, &events) {
                return Err(STALE.into());
            }
            if self.checks_frame_layout() {
                // Full-screen Drive: the click goes to whatever is under the
                // point now, on a frame up to KEEP_FRAMES old.
                self.b.input.check_frame(seq, &events)?;
            }
        }
        // Fail closed: typing into a password field needs the user's yes on
        // this very line, whatever the brain could name. Nothing is typed;
        // the brain asks and sends the line again with `confirmed`.
        // Return submits the field and Space presses what has focus, so they
        // need the yes too; text that leaves the field with Tab and goes on
        // lands in a field this read never saw, so it needs one whatever the
        // focus (found in review).
        // On a frame this client no longer holds (or none named), those
        // lines stay refused even with the yes, as before keys and text ran
        // without their frame: credentials are only typed against the frame
        // the user saw. Keys and text into any other field still run.
        let retained = named.and_then(|seq| self.sent(seq));
        // Only the newest SECRET_KEEP_FRAMES count here, however many frames
        // pointer lines may name.
        let frame_retained =
            named.is_some_and(|seq| self.frames.iter().rev().take(SECRET_KEEP_FRAMES).any(|s| s.seq == seq));
        // What had focus when the line was planned, unless this client did
        // something since: then focus is expected to have moved.
        let planned = retained
            .filter(|s| s.seq > self.acted_seq)
            .and_then(|s| Some((s.focus.clone()?, s.map)));
        let ask = c.confirmed != Some(true);
        let lands = if into_focused_field(&line) && (ask || !frame_retained || planned.is_some()) {
            has_read = true;
            self.keys_land(planned)
        } else {
            KeysLand::default()
        };
        if lands.elsewhere {
            // The user (or the app) moved focus since: another field.
            return Err(STALE.into());
        }
        let secret = leaves_field_then_types(&line) || lands.in_secret;
        if mapping.is_none() && !frame_retained && secret {
            return Err("no_frame_mapping".into());
        }
        if ask && secret {
            return Err(privacy::SECURE_FIELD.into());
        }
        if has_read {
            self.still_wanted()?;
        }
        let via = self.post(c, &events, target)?;
        if !matches!(
            line,
            Line::Move { .. } | Line::Release { .. } | Line::Scroll { dx: 0, dy: 0, .. }
        ) {
            self.record_action();
        }
        match line {
            Line::Click { x, y, .. } | Line::Double { x, y } => {
                self.clicked = Some(((x, y), mapping.expect("click requires a frame mapping")));
                self.secure_focus = false;
            }
            _ => {}
        }
        Ok(typed_observed(json!({ "via": via }), self.b.input.take_typed_check()))
    }

    /// Full-screen Drive mode: pointer input lands on whatever window is
    /// under the point, not on a bound target.
    fn checks_frame_layout(&self) -> bool {
        self.cfg.mode == Mode::Drive && self.binding().is_none()
    }

    fn post(
        &mut self,
        c: &WireCommand,
        events: &[plan::PlannedEvent],
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        self.note_own_input(None);
        self.b.input.allow_secure(c.confirmed == Some(true));
        self.b.input.post(events, self.cfg.mode, target).inspect_err(|e| {
            if may_have_worked(e) {
                self.record_action();
            }
            // Part of the events may have gone out: let go of anything
            // the agent still holds before reporting the failure.
            let released = self.release_input();
            if !released.is_empty() {
                self.log.push(format!("released after a failed post: {released:?}"));
            }
            if self.cfg.platform.as_deref() == Some("windows")
                && self.cfg.mode == Mode::Background
                && e == "off_target_window"
                && let Some(hint) = refusal_hint(events)
            {
                self.refusals.push(InputRefusal {
                    cmd_id: c.cmd_id.clone(),
                    hint,
                });
            }
        })
    }

    fn sent(&self, seq: u32) -> Option<&Sent> {
        self.frames.iter().find(|s| s.seq == seq)
    }

    /// Input of this client goes out now: into `field`, or anywhere. What
    /// changes after it is not taken for the user's doing.
    fn note_own_input(&mut self, field: Option<&AxElement>) {
        self.acted_seq = self.seq;
        for t in &mut self.tables {
            match field {
                None => t.acted = true,
                Some(el) => t
                    .typed
                    .extend(t.rows.iter().filter(|r| same_control(&r.el, el)).filter_map(|r| r.el.n)),
            }
        }
    }

    /// Whether the screen under a pointer line is still laid out as in frame
    /// `seq`: the display where it was, and in Private mode the same windows
    /// of the target under each point it goes to. Otherwise the click would
    /// land on whatever is there now. While the agent holds a button the
    /// windows may move: it is dragging one.
    fn in_place(&mut self, seq: u32, events: &[plan::PlannedEvent]) -> bool {
        self.b.capture.refresh();
        let Some(bounds) = self.b.capture.display_bounds(self.cfg.scope.display()) else {
            return false;
        };
        let Some(sent) = self.sent(seq) else { return false };
        if bounds != sent.bounds {
            return false;
        }
        let dragging = self.b.input.held().iter().any(|h| h.starts_with("mouse_"));
        if dragging || !matches!(self.cfg.scope, CaptureScope::Private { .. }) {
            return true;
        }
        let Ok(now) = privacy::plan_capture(&self.cfg.scope, bounds, &self.b.capture.windows()) else {
            return false;
        };
        let now = now.keep.unwrap_or_default();
        events.iter().all(|e| match e {
            plan::PlannedEvent::MouseMove { x, y } => privacy::same_windows_at(&sent.keep, &now, (*x, *y)),
            _ => true,
        })
    }

    /// Whether keys would land in a password field of the bound target: the
    /// last element line focused one, it has keyboard focus, or the last
    /// click landed in one. Reads roles, frames and focus only (no value).
    /// Fails closed: a read that fails (a timeout, a dead bus) or no frame
    /// to read it for counts as a password field. Without a target nothing
    /// is read (no other app's tree): Background needs a target, and this
    /// client refuses Drive, so it counts as one too.
    ///
    /// The same read tells whether focus is on another control than `planned`,
    /// what had it in the frame the line was planned on (with that frame's
    /// mapping). A read that shows no focus proves nothing: not every app
    /// says what has it, and none does while it is behind another. One that
    /// left something out may have left the focused password field out, so
    /// without a focused control it counts as one.
    fn keys_land(&mut self, planned: Option<(Focus, Mapping)>) -> KeysLand {
        let secret = KeysLand {
            in_secret: true,
            elsewhere: false,
        };
        if self.secure_focus {
            eprintln!("diag keys_land: secure_focus flag set");
            return secret;
        }
        let Some(target) = self.binding() else {
            return secret;
        };
        let (clicked, m) = match self.clicked {
            Some((p, m)) => (Some(p), m),
            None => match self.frames.back() {
                Some(s) => (None, s.map),
                None => return secret,
            },
        };
        match self.b.ax.tree(target, m.region, m.frame) {
            Ok(tree) => {
                let now = privacy::focus_of(&tree, target);
                let unseen = self.b.ax.cut_short() && !now.as_ref().is_some_and(Focus::is_control);
                eprintln!(
                    "diag keys_land: cut_short={} focus={} into_secure={} focused={:?} clicked={clicked:?}",
                    self.b.ax.cut_short(),
                    now.is_some(),
                    privacy::types_into_secure(&tree, target, clicked),
                    privacy::focused_element(&tree, target).map(|f| f.0),
                );
                KeysLand {
                    in_secret: unseen || privacy::types_into_secure(&tree, target, clicked),
                    elsewhere: planned
                        .zip(now)
                        .is_some_and(|((then, map), now)| now.is_other(&then, map == m)),
                }
            }
            Err(e) => {
                self.log
                    .push(format!("focus read failed, counted as a password field: {e}"));
                secret
            }
        }
    }

    /// Let go of every key and button the agent holds (drive mode), as a stop
    /// does: a held mouse button goes back to where it went down first.
    /// Returns the names released; a failure is logged, never fatal.
    pub fn release_input(&mut self) -> Vec<String> {
        self.release(true)
    }

    fn release(&mut self, back: bool) -> Vec<String> {
        if self.cfg.mode.posts_nothing() {
            return Vec::new();
        }
        let res = if back {
            self.b.input.let_go()
        } else {
            self.b.input.release_all()
        };
        match res {
            Ok(names) => names,
            Err(e) => {
                self.log.push(format!("release failed: {e}"));
                Vec::new()
            }
        }
    }

    /// The OS user-input monitor, polled between brain messages and before
    /// every command.
    pub fn set_user_monitor(&mut self, monitor: UserMonitor) {
        self.monitor = Some(monitor);
    }

    /// Feed everything the user did since the last poll to the session.
    /// Returns the strongest decision (KillAll over Interrupt over Ignore).
    pub fn poll_user(&mut self) -> Result<Decision, String> {
        let events = match self.monitor.as_mut() {
            Some(m) => m(),
            None => return Ok(Decision::Ignore),
        };
        let mut strongest = Decision::Ignore;
        for e in events {
            match self.on_user_event(e)? {
                Decision::KillAll => strongest = Decision::KillAll,
                Decision::Interrupt if strongest == Decision::Ignore => strongest = Decision::Interrupt,
                _ => {}
            }
        }
        Ok(strongest)
    }

    /// `open "name"`: no input events. A session with a target app opens only
    /// that app (`Notepad` is `notepad.exe`, `Calculator` is the
    /// `CalculatorApp` it is shared as). Dry-run plans it. The shared app is
    /// open while its bound process runs (the Windows client opens it at the
    /// start when it was not), so that answers `already-open` instead
    /// of a refusal the planner kept working around. Anything else
    /// opens in Drive only, and only when the client has a launcher
    /// ([`Client::set_opener`]): without one, acting says so instead of
    /// acknowledging it.
    fn open(&mut self, name: &str) -> Result<Value, String> {
        if let CaptureScope::Private {
            name: target, binding, ..
        } = &self.cfg.scope
        {
            if !names_app(name, target) {
                return Err("off_target_app".into());
            }
            if self.cfg.mode == Mode::DryRun {
                return Ok(json!({ "via": "dry-run", "planned": ["open"] }));
            }
            if self.b.probe.start_time(binding.pid) != Some(binding.start_time) {
                return Err("target_exited: target exited or its pid was reused".into());
            }
            // A live process is not enough: a Store app can stay suspended
            // with no window after it was closed (second opinion).
            let shown = self
                .b
                .capture
                .windows()
                .iter()
                .any(|w| w.owner == *binding && w.on_screen);
            if !shown {
                return Err("target_not_shown: the shared app has no window on screen".into());
            }
            return Ok(json!({ "via": "already-open" }));
        }
        if self.cfg.mode == Mode::DryRun {
            return Ok(json!({ "via": "dry-run", "planned": ["open"] }));
        }
        // Opening brings the app to the front: Background must never take
        // the foreground (#747), so only Drive opens.
        if self.cfg.mode != Mode::Drive {
            return Err("background_focus: opening an app takes the foreground; use Drive mode".into());
        }
        match self.opener.as_mut() {
            Some(open) => open(name).map(|how| json!({ "via": how })),
            None => Err("bad_command: this client cannot open apps or folders yet".into()),
        }
    }

    fn run_element(&mut self, c: &WireCommand, line: &Line) -> Result<Value, String> {
        let target = self.binding().ok_or("no_target_app")?;
        let r = c.element.as_ref().ok_or("bad_command: element line without a table")?;
        let n = match line {
            Line::PressElement { n } | Line::TypeElement { n, .. } | Line::FocusElement { n } => *n,
            _ => unreachable!(),
        };
        if n != r.n {
            return Err("bad_command: element id differs from the table reference".into());
        }
        // Re-read: the element must still be there with the same role, name
        // and frame, in the same window, list row and dialog, and only once.
        let m = self.frames.back().map(|s| s.map).ok_or("no_frame_mapping")?;
        let tree = self.b.ax.tree(target, m.region, m.frame)?;
        self.still_wanted()?;
        let (now, _) = privacy::table_rows(&tree, target, m.frame);
        let table = self.tables.iter().find(|t| t.id == r.table).ok_or(STALE)?;
        if table.seq <= self.stale_through {
            return Err(STALE.into()); // read before the window went away
        }
        let planned = table.rows.iter().find(|r| r.el.n == Some(n)).ok_or(STALE)?;
        let current = pick(planned, &table.rows, &now)?;
        if privacy::other_item(planned, current, &table.rows, &now) {
            return Err(STALE.into()); // the list moved: another row is there now
        }
        if matches!(line, Line::PressElement { .. }) && privacy::other_question(planned, current) {
            return Err(STALE.into()); // the same OK under another question
        }
        if matches!(line, Line::TypeElement { .. })
            && !table.acted
            && !table.typed.contains(&n)
            && !same_text(&planned.el, &current.el)
        {
            return Err(STALE.into()); // the user is typing in it
        }
        let current = current.el.clone();
        let action = match line {
            Line::PressElement { .. } => AxAction::Press,
            Line::FocusElement { .. } => AxAction::Focus,
            Line::TypeElement { text, .. } => AxAction::Insert(text.clone()),
            _ => unreachable!(),
        };
        if current.enabled == Some(false) && action != AxAction::Focus {
            return Err("element_disabled".into());
        }
        // Background mode must not steal foreground focus (#747): a Focus
        // action (or Press on a text field, which focuses) is refused
        // recoverably so the planner can use coordinates or ask for Drive.
        // Dry-run above already planned it without posting anything.
        // A password row: every element line on it would focus it (`type #N`
        // focuses it before the keys), so in Background it is refused here,
        // before the `secure_field` check, whether or not the line carries the
        // yes: the user is never asked for a line that cannot run.
        let secure_row = current.role == privacy::SECURE_ROLE;
        eprintln!("diag element: role={} title={:?}", current.role, current.title);
        if self.cfg.mode == Mode::Background && secure_row {
            return Err(privacy::SECURE_BACKGROUND_FOCUS.into());
        }
        if self.cfg.mode == Mode::Background
            && (matches!(action, AxAction::Focus)
                || (matches!(action, AxAction::Press)
                    && matches!(current.role.as_str(), "field" | "combobox" | "document")))
        {
            return Err(
                "background_focus: focusing would steal the foreground in Background mode; use coordinates or Drive mode"
                    .into(),
            );
        }
        let read_back = json!({ "role": current.role, "title": current.title, "label": current.label });
        if self.cfg.mode == Mode::DryRun {
            let verb = match action {
                AxAction::Press => "press",
                AxAction::Focus => "focus",
                AxAction::Insert(_) => "insert",
            };
            return Ok(json!({ "via": "dry-run", "planned": [format!("ax {verb} #{n}")], "element": read_back }));
        }
        let secure = current.role == privacy::SECURE_ROLE;
        if secure && let AxAction::Insert(text) = &action {
            // Never typed into without the user's yes on this line. With it:
            // AX focus, then the keys (a password field's value is never read
            // or set through accessibility).
            if c.confirmed != Some(true) {
                return Err(privacy::SECURE_FIELD.into());
            }
            self.b
                .ax
                .act(target, &current, &AxAction::Focus)
                .inspect_err(|e| self.note_unsure(e, secure))?;
            self.clicked = None;
            self.secure_focus = true;
            self.note_own_input(Some(&current));
            let events = plan::plan(&Line::Type { text: text.clone() }, &m)?;
            self.still_wanted()?; // the app can take as long over the focus
            let via = self.post(c, &events, Some(target))?;
            self.record_action();
            return Ok(json!({ "via": via, "element": read_back }));
        }
        // Typing changes that field; a press can change any of them.
        self.note_own_input(matches!(action, AxAction::Insert(_)).then_some(&current));
        let via = self
            .b
            .ax
            .act(target, &current, &action)
            .inspect_err(|e| self.note_unsure(e, secure))?;
        // Only an action that actually focuses an element moves keyboard focus.
        // ValuePattern.SetValue (`ax-value`), AT-SPI EditableText (`ax-insert`)
        // and Invoke/Toggle/DoAction (`ax-press`) can act without moving focus
        // out of a previously clicked or focused password field.
        if secure {
            self.clicked = None;
            self.secure_focus = true;
        } else if via == "ax-focus" {
            self.clicked = None;
            self.secure_focus = false;
        }
        self.record_action();
        Ok(json!({ "via": via, "element": read_back }))
    }

    /// An element action that failed and may have happened all the same (the
    /// app did not answer in time): it gets its fresh frame as one that
    /// worked, and a password field it was for counts as focused.
    fn note_unsure(&mut self, why: &str, secure: bool) {
        if may_have_worked(why) {
            self.record_action();
            self.secure_focus |= secure;
        }
    }

    /// A line that read the screen acts only when the user did nothing
    /// meanwhile: Esc twice or a takeover during the read stops it before
    /// anything goes out, and has answered it already.
    fn still_wanted(&mut self) -> Result<(), String> {
        match self.poll_user()? {
            Decision::Ignore => Ok(()),
            _ => Err(INTERRUPTED.into()),
        }
    }

    /// A control read can take seconds in a busy app. Looks at the user's
    /// input again after one: true when they stopped, and then nothing of that
    /// read may be sent or kept.
    fn stopped_during_read(&mut self) -> Result<bool, String> {
        self.poll_user()?;
        Ok(self.stopped)
    }

    /// Feed one user input event from the OS monitor. Esc twice stops the
    /// session for good; other user input NACKs what is in flight.
    ///
    /// Takeover follows the macOS client: it applies while commands are in
    /// flight or the agent holds a key or button, and not in background or
    /// guide mode (the user keeps working elsewhere there). Esc twice applies
    /// in every mode. Both let go of whatever the agent holds.
    pub fn on_user_event(&mut self, e: UserEvent) -> Result<Decision, String> {
        let interrupts = !matches!(self.cfg.mode, Mode::Background | Mode::Guide);
        // A dry run posts nothing, so there is no pointer to fight over: moving
        // the mouse to watch it must not cancel it. A click, a key or a scroll
        // still does.
        let interrupts = interrupts && !(self.cfg.mode == Mode::DryRun && e.kind == UserEventKind::MouseMove);
        let busy = interrupts && (!self.queue.is_empty() || !self.b.input.held().is_empty());
        let d = self.arbiter.observe(e, busy);
        let scope = match d {
            Decision::Ignore => return Ok(d),
            Decision::Interrupt => NackScope::UserInput,
            Decision::KillAll => {
                self.stopped = true;
                self.deny_pending()?;
                self.notify(UiEvent::Stopped);
                NackScope::Escape
            }
        };
        let released = self.release_input();
        self.wake = None;
        let cmd_ids: Vec<String> = self.queue.drain(..).map(|c| c.cmd_id).collect();
        let at = self.now();
        self.finished.extend(cmd_ids.iter().map(|id| CommandResult {
            cmd_id: id.clone(),
            ok: false,
            at,
            error: Some(INTERRUPTED.into()),
            observed: None,
        }));
        let nack = InputNack {
            scope,
            cmd_ids,
            released,
        };
        self.send(ev::INPUT_NACK, &nack)?;
        self.send_results()?;
        Ok(d)
    }

    /// `client.state` with the pointer and held keys. `frontmost` is the
    /// frontmost app instance; only the target's name is ever sent.
    pub fn send_state(
        &mut self,
        held: Vec<String>,
        pointer: Point,
        frontmost: Option<TargetBinding>,
    ) -> Result<(), String> {
        let state = ClientState {
            held,
            frontmost_app: privacy::frontmost_for_wire(frontmost, &self.cfg.scope),
            pointer,
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
            ax_focus: self.reported_focus.clone(),
            frames_held: self.frames_held.as_ref().map(|(why, _)| why.clone()),
            frames_held_since: self.frames_held.as_ref().map(|(_, since)| *since),
        };
        self.send(ev::CLIENT_STATE, &state)
    }

    /// Tell the brain what has keyboard focus in the bound target, read from
    /// the tree of the frame just captured: `client.state` `ax_focus` with the
    /// element's role and name, never its value, and `after_cmd`, the last
    /// command run before the read (the brain ignores a report older than a
    /// line that may have moved focus). Sent when it changed, and once more
    /// on the first frame `FOCUS_SETTLE` after the last command: the brain
    /// does not count a report that arrives sooner after a line that may have
    /// moved focus, and would never get a later one. Without it the
    /// gate cannot tell what Space or Return would press, so every typed
    /// space asked and a headless client refused it (public #3003, #1966).
    /// A report without `ax_focus` (nothing of the target has focus) clears
    /// the brain's last one. The pointer is not tracked here: it is sent as
    /// (0, 0), which the brain does not read (a request's pointer comes with
    /// the request).
    fn report_focus(&mut self, tree: &[AxNode], target: TargetBinding) -> Result<(), String> {
        let focus = privacy::focused_element(tree, target).map(|(role, title)| AxFocus {
            role,
            title,
            context: None,
            after_cmd: self.last_ran.clone(),
            bundle: None,
        });
        let settled = self.last_ran_at.is_none_or(|t| t.elapsed() >= FOCUS_SETTLE);
        let resend = !self.focus_settled && settled && focus.is_some();
        if self.reported_focus == focus && !resend {
            return Ok(());
        }
        self.reported_focus = focus;
        self.focus_settled = settled;
        let held = self.b.input.held();
        self.send_state(held, Point { x: 0.0, y: 0.0 }, None)
    }

    /// The CLI prints these once at exit, after releasing input.
    pub fn refusal_hints(&self) -> impl Iterator<Item = String> + '_ {
        self.refusals.iter().map(|r| format!("{}: {}", r.cmd_id, r.hint))
    }
}

/// Exit, an error or a panic: never leave a key or button down.
impl<T: Transport> Drop for Client<T> {
    fn drop(&mut self) {
        let _ = self.release_input();
    }
}

/// The pixel box a drawing covers (a point's ring included).
fn draw_bounds(d: &lines::Draw) -> [i64; 4] {
    use lines::Draw;
    match d {
        Draw::Circle { x, y, r, .. } => [x - r, y - r, 2 * r, 2 * r],
        Draw::Arrow { x1, y1, x2, y2, .. } => {
            let (x, y) = ((*x1).min(*x2), (*y1).min(*y2));
            [x, y, (x1 - x2).abs().max(1), (y1 - y2).abs().max(1)]
        }
        Draw::Highlight { x, y, w, h, .. } => [*x, *y, *w, *h],
        Draw::Point { x, y, .. } => [x - 22, y - 22, 44, 44],
        Draw::Clear => [0, 0, 0, 0],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_lines_read_back_is_named_in_observed() {
        let base = || json!({ "via": "pid-events" });
        assert_eq!(typed_observed(base(), None), base());
        assert_eq!(
            typed_observed(base(), Some(TypedCheck::Verified)),
            json!({ "via": "pid-events", "verified": true })
        );
        assert_eq!(
            typed_observed(base(), Some(TypedCheck::Unverified("read_failed"))),
            json!({ "via": "pid-events", "verified": false, "unverified": "read_failed" })
        );
    }

    #[test]
    fn an_open_names_the_shared_app_by_its_process_or_its_everyday_name() {
        // On a Windows test machine: --private CalculatorApp, and the planner wrote open "Calculator".
        assert!(names_app("Calculator", "CalculatorApp"));
        assert!(names_app("calculatrice", "CalculatorApp"));
        assert!(names_app("Word", "WINWORD") && names_app("Microsoft Excel", "excel"));
        assert!(names_app("Calculator", "win32calc"));
        for name in ["LibreOffice", "LibreOffice Writer", "soffice.exe", "soffice"] {
            assert!(names_app(name, "soffice.bin"), "{name}");
        }
        assert!(!names_app("Word", "wordpad"));
        assert!(names_app("the Settings", "SystemSettings"));
        assert!(names_app("File Explorer", "explorer"));
        assert!(names_app("Bloc-notes", "notepad"));
        assert!(names_app("notepad.exe", "Notepad"));
        assert!(names_app(" NOTEPAD ", "notepad.exe"));
        assert!(
            names_app("Notepad", r"C:\Windows\System32\notepad.exe"),
            "--private as a path"
        );
        // Never another app, and never the other way round.
        assert!(!names_app("Calculator", "notepad"));
        assert!(!names_app("CalculatorApp", "calculator"));
        assert!(!names_app("Settings", "explorer"));
        assert!(!names_app("", "notepad"));
    }

    #[test]
    fn a_refusal_hint_needs_one_unambiguous_input_family() {
        use crate::lines::parse;
        use crate::plan::plan;
        let m = Mapping {
            region: [0.0, 0.0, 10.0, 10.0],
            frame: [10, 10],
        };
        let planned = |l: &str| plan(&parse(l).unwrap(), &m).unwrap();
        assert_eq!(refusal_hint(&planned("click 1 1")), Some(POINTER_REFUSAL_HINT));
        assert_eq!(refusal_hint(&planned(r#"type "x""#)), Some(KEYBOARD_REFUSAL_HINT));
        assert_eq!(refusal_hint(&planned("press a")), Some(KEYBOARD_REFUSAL_HINT));
        assert_eq!(refusal_hint(&planned("wait 10")), None, "sleeps only");
        assert_eq!(refusal_hint(&[]), None, "nothing to post");
        let mixed = [planned("click 1 1"), planned("press a")].concat();
        assert_eq!(refusal_hint(&mixed), None, "both families: no guess");
    }

    // Public #3210: Client::start never panics on its deadline arithmetic.
    fn client(token: Option<&str>) -> (Client<crate::transport::MemTransport>, crate::transport::MemTransport) {
        let (transport, brain) = crate::transport::mem_pair();
        let (backends, _) = crate::fakes::backends(None);
        let mut cfg = ClientConfig::new("freefall-test/0.1");
        cfg.owner_token = token.map(str::to_string);
        (Client::new(cfg, transport, backends), brain)
    }

    fn created(brain: &mut crate::transport::MemTransport) {
        let body = json!({"session": "s_1", "brain": "test"});
        brain
            .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &body))
            .unwrap();
    }

    #[test]
    fn start_with_the_longest_timeout_does_not_overflow() {
        let (mut c, mut brain) = client(None);
        created(&mut brain);
        let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| c.start(Duration::MAX)));
        assert!(got.is_ok(), "start panicked on Duration::MAX");
        assert_eq!(got.unwrap().unwrap().session, "s_1");
    }

    #[test]
    fn start_with_a_passed_deadline_returns_an_error() {
        for token in [None, Some("t0ken")] {
            let (mut c, _brain) = client(token);
            let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| c.start(Duration::ZERO)));
            let err = got.expect("start panicked").expect_err("no session.created arrived");
            assert!(err.contains("no session.created"), "{err}");
        }
    }

    #[test]
    fn start_with_a_silent_brain_returns_an_error_after_its_timeout() {
        let (mut c, _brain) = client(None);
        let t0 = Instant::now();
        let err = c.start(Duration::from_millis(30)).expect_err("nothing was sent");
        assert!(err.contains("no session.created"), "{err}");
        assert!(t0.elapsed() < Duration::from_secs(5));
    }
}
