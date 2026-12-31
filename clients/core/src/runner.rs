//! The command line both client binaries share.
//!
//! ```text
//! freefall-windows [--fake] [--brain ws://127.0.0.1:8765/v1/session] [--text "..."]
//!                  [--mode dry-run|background|guide|drive --drive-consent] [--private NAME] [--seconds N]
//!                  [--voice | --voice-file WAV] [--live [--live-provider SPEC] [--speak]]
//!                  [--display N] [--confirm ask|deny] [--yes] [--show-password-managers]
//! ```
//!
//! A task is typed (`--text`), spoken (`--voice`: the microphone until Enter
//! or the end of input; `--voice-file`: a WAV file) or Live (`--live`: the
//! screen and the microphone stream to the Live model until Enter, Esc twice
//! or `--seconds`). Drive posts real input and needs `--drive-consent`.
//! Confirmations are denied unless `--confirm ask`: then each one is printed
//! as a `confirm-request:` line and answered by a `yes` line on stdin.
//!
//! Password manager windows are blacked out of every frame unless
//! `--show-password-managers` is given.
//!
//! Dry-run is the default. `--fake` uses the fake backends (fixture frame,
//! scripted accessibility tree, input recorder): nothing on this machine is
//! captured or touched. Without `--fake` the OS backends are used once they
//! exist. A headless client denies every confirmation.

use std::time::{Duration, Instant};

use crate::backend::Backends;
use crate::consent;
use crate::disclosure;
use crate::fakes;
use crate::owner;
use crate::privacy::{CaptureScope, TargetBinding, WindowInfo, private_display};
use crate::protocol::{BrainEvent, CommandResult, DEFAULT_BRAIN_URL, DisplayInfo, Mode};
use crate::safety::MONITOR_LOST;
use crate::session::{ANOTHER_FREEFALL, Client, ClientConfig, UserMonitor};
use crate::transport::{Transport, WsTransport};
use crate::typed::without_typed_text;
use crate::ui::{AnswerSource, AudioSource, UiObserver};
use crate::voice::{self, AudioSink, Control, OpenMic};
use std::rc::Rc;

/// Where a spoken task comes from.
#[derive(Debug, Clone, PartialEq)]
pub enum Voice {
    /// The default microphone, until Enter (or the end of input).
    Mic,
    /// A WAV file, played in real time.
    File(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    pub brain: String,
    pub text: Option<String>,
    pub mode: Mode,
    pub private: Option<String>,
    pub fake: bool,
    pub seconds: u64,
    /// Accept the recipients the run names without being asked (real runs
    /// ask in the terminal before the first frame).
    pub yes: bool,
    /// Push to talk instead of `--text`.
    pub voice: Option<Voice>,
    /// Live mode instead of a task.
    pub live: bool,
    pub live_provider: Option<String>,
    /// Play the Live model's voice.
    pub speak: bool,
    /// The user allowed Drive (real clicks and keys) for this run.
    pub drive_consent: bool,
    /// Ask about each confirmation (stdout line, stdin answer) instead of denying.
    pub confirm_ask: bool,
    /// Send password manager windows as they are (`--show-password-managers`);
    /// by default every frame blacks them out.
    pub show_password_managers: bool,
    /// Full screen: the display to share, by its number. None: display 1.
    pub display: Option<u32>,
}

/// The flags of these clients that take a value, and those that take none:
/// one of them where a value belongs means the value was forgotten.
const VALUE_FLAGS: [&str; 10] = [
    "--brain",
    "--text",
    "--mode",
    "--private",
    "--seconds",
    "--voice-file",
    "--live-provider",
    "--confirm",
    "--max-width",
    "--display",
];
const PLAIN_FLAGS: [&str; 10] = [
    "--fake",
    "--yes",
    "--voice",
    "--live",
    "--speak",
    "--drive-consent",
    "--show-password-managers",
    "--help",
    "-h",
    VERSION_FLAG,
];
const VERSION_FLAG: &str = "--version";
/// The longest `--private` name, as the brain's own limit for an app name.
const PRIVATE_MAX: usize = 256;

/// Whether `flag` is followed by its value.
pub fn takes_value(flag: &str) -> bool {
    VALUE_FLAGS.contains(&flag)
}

pub fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut a = Args {
        brain: DEFAULT_BRAIN_URL.into(),
        text: None,
        mode: Mode::DryRun,
        private: None,
        fake: false,
        seconds: 30,
        yes: false,
        voice: None,
        live: false,
        live_provider: None,
        speak: false,
        drive_consent: false,
        confirm_ask: false,
        show_password_managers: false,
        display: None,
    };
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut value = || {
            it.next()
                .filter(|v| !v.trim().is_empty() || flag == "--text") // said below, in its own words
                .filter(|v| !takes_value(v) && !PLAIN_FLAGS.contains(&v.as_str()))
                .cloned()
                .ok_or(format!("{flag} needs a value"))
        };
        match flag.as_str() {
            "--brain" => a.brain = value()?,
            // Given twice, the first request or app was dropped without a word
            // (public #3258): refuse instead, before anything is sent or shared.
            "--text" if a.text.is_some() => return Err(REPEATED_TEXT.into()),
            "--text" => a.text = Some(value()?),
            "--mode" => a.mode = Mode::parse(&value()?).ok_or("mode is dry-run, background, guide or drive")?,
            "--private" if a.private.is_some() => {
                return Err("--private was given more than once: a run shares one app".into());
            }
            "--private" => {
                let name = value()?;
                if name.chars().count() > PRIVATE_MAX {
                    return Err(format!(
                        "--private needs an app name or path of at most {PRIVATE_MAX} characters"
                    ));
                }
                a.private = Some(name);
            }
            "--seconds" => a.seconds = value()?.parse().map_err(|_| "seconds must be a number")?,
            "--fake" => a.fake = true,
            "--yes" => a.yes = true,
            "--voice" => a.voice = Some(Voice::Mic),
            "--voice-file" => a.voice = Some(Voice::File(value()?)),
            "--live" => a.live = true,
            "--live-provider" => a.live_provider = Some(value()?),
            "--speak" => a.speak = true,
            "--drive-consent" => a.drive_consent = true,
            "--confirm" => {
                a.confirm_ask = match value()?.as_str() {
                    "ask" => true,
                    "deny" => false,
                    _ => return Err("confirm is ask or deny".into()),
                }
            }
            "--show-password-managers" => a.show_password_managers = true,
            "--display" if a.display.is_some() => {
                return Err("--display was given more than once: a run shares one display".into());
            }
            "--display" => {
                a.display = Some(
                    value()?
                        .parse()
                        .ok()
                        .filter(|n| *n > 0)
                        .ok_or("--display needs the number of a display, for example --display 2")?,
                );
            }
            "--help" | "-h" => return Err(USAGE.into()),
            VERSION_FLAG => return Err(VERSION_FLAG.into()),
            // The brain's flags. The value may be a mistyped key: not repeated.
            f if ["--provider", "--model"].contains(&f.split('=').next().unwrap_or(f)) => return Err(MODEL_FLAG.into()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    // Drive posts real clicks and keys at the pointer the user also uses: it
    // runs only with the user's explicit consent for this run (the tray asks
    // in a dialog of its own; in a terminal, the flag is the answer). The
    // drive fixes from the #55 review (held keys, takeover, Esc twice, a
    // cut-short SendInput, Private-mode targets) run on the Windows desktop
    // in tests/e2e_windows.rs.
    if a.mode == Mode::Drive && !a.drive_consent {
        return Err("drive mode posts real clicks and keys: add --drive-consent to allow it for this run".into());
    }
    if a.drive_consent && a.mode != Mode::Drive {
        return Err("--drive-consent goes with --mode drive".into());
    }
    // With --live, --voice-file stands in for the microphone.
    let tasks = [a.text.is_some(), a.voice.is_some() && !a.live, a.live]
        .iter()
        .filter(|t| **t)
        .count();
    if tasks > 1 {
        return Err("give one of --text, --voice, --voice-file or --live".into());
    }
    if (a.live_provider.is_some() || a.speak) && !a.live {
        return Err("--live-provider and --speak go with --live".into());
    }
    // Background acts only on a bound app, and only --private binds one: a full
    // screen session would answer every acting line with no_target_app (#1155).
    if a.mode == Mode::Background && a.private.is_none() {
        return Err("background mode acts on one app: add --private APP, for example --private notepad".into());
    }
    if a.text.as_ref().is_some_and(|text| text.trim().is_empty()) {
        return Err("--text needs a non-empty request".into());
    }
    if a.display.is_some() && a.private.is_some() {
        return Err("--display goes with the full screen: --private follows the app to its display".into());
    }
    Ok(a)
}

/// `--display N` names no display there is: say which there are.
fn no_such_display(wanted: u32, displays: &[DisplayInfo]) -> String {
    let there: Vec<String> = displays
        .iter()
        .map(|d| {
            format!(
                "{} ({} x {} at {}, {})",
                d.id, d.width_pt, d.height_pt, d.origin[0], d.origin[1]
            )
        })
        .collect();
    format!(
        "display {wanted} is not connected, so nothing was shared. Choose one of: {}",
        there.join("; ")
    )
}

/// Platforms whose `--private` session starts on the display showing the
/// bound app (`private_display`) instead of display 1. On Windows and X11
/// the app can sit on any monitor; a Wayland window stream is one display,
/// which this picks too. macOS keeps display 1.
fn picks_private_display(platform: Option<&str>) -> bool {
    matches!(platform, Some("windows" | "linux"))
}

/// The display a `--private` session starts on when there are several: the
/// one showing most of the bound app's top window. On Linux a window may not
/// count as on screen yet at startup (X11 marks a window it starts tracking
/// as not painted until Damage reports it drawn), so with none found the
/// session starts on display 1, as before; capture still checks the bound
/// instance on every frame. Windows keeps refusing (None).
fn startup_private_display(
    platform: Option<&str>,
    binding: TargetBinding,
    displays: &[DisplayInfo],
    windows: &[WindowInfo],
) -> Option<u32> {
    private_display(binding, displays, windows).or_else(|| (platform == Some("linux")).then_some(1))
}

const REPEATED_TEXT: &str = "--text was given more than once: this client takes one --text per run \
     (for several tasks, put them in one --text as a numbered list, one task per line)";

const MODEL_FLAG: &str = "the brain picks the model, not this client: start the brain with --provider PROVIDER:MODEL \
     (freefall-brain --provider openrouter:google/gemini-3.1-flash-lite), then point this client at it with --brain URL";

pub const USAGE: &str = "usage: [--fake] [--brain URL] [--text TEXT | --voice | --voice-file WAV | --live [--live-provider SPEC] [--speak]] [--mode dry-run|background|guide|drive --drive-consent] [--private NAME | --display N] [--seconds N] [--confirm ask|deny] [--yes] [--show-password-managers]
Without --text, check the brain connection and exit. The default mode is dry-run.
--fake uses a simulated desktop. It does not select an offline model.
--version prints the version of this client.";

/// This process's arguments. A file name on Linux can hold bytes that are no
/// text at all: say so instead of stopping with a panic.
pub fn args_from_env() -> Result<Vec<String>, String> {
    unicode_args(std::env::args_os().skip(1))
}

fn unicode_args(args: impl Iterator<Item = std::ffi::OsString>) -> Result<Vec<String>, String> {
    args.map(|a| {
        a.into_string()
            .map_err(|_| "error: command-line arguments must be valid Unicode".to_string())
    })
    .collect()
}

/// What `--version` prints, from a client name such as `freefall-linux/0.4`:
/// that name carries only the first two numbers.
fn version_line(client_name: &str) -> String {
    let name = client_name.split('/').next().unwrap_or(client_name);
    format!("{name} {}", env!("CARGO_PKG_VERSION"))
}

/// Handle help, the version and argument errors before opening any desktop
/// backend. `more_usage`: the lines of a client's own flags.
pub fn parsed_or_exit(client_name: &str, args: Result<Vec<String>, String>, more_usage: &str) -> Result<Args, i32> {
    args.and_then(|args| parse_args(&args)).map_err(|message| {
        if message == USAGE {
            println!("{message}{more_usage}");
            0
        } else if message == VERSION_FLAG {
            println!("{}", version_line(client_name));
            0
        } else {
            let more = if message.contains(USAGE) { more_usage } else { "" };
            eprintln!("{message}{more}");
            2
        }
    })
}

/// [`parsed_or_exit`] for this process's arguments.
pub fn cli_args(client_name: &str) -> Result<Args, i32> {
    parsed_or_exit(client_name, args_from_env(), "")
}

/// The fake app instance `--private` binds to in fake runs.
pub const FAKE_TARGET: TargetBinding = TargetBinding {
    pid: 4242,
    start_time: 1,
};
const TASK_TIMEOUT: &str = "timed out before the task ended";

/// [`TASK_TIMEOUT`] with the limit that ran out and, in a terminal, how to
/// raise it. The desktop app has no `--seconds` to name.
fn timed_out(seconds: u64, terminal: bool) -> String {
    let more = if terminal {
        "; for a longer task, give --seconds a larger number"
    } else {
        ""
    };
    format!("{TASK_TIMEOUT} (the limit was {seconds} s{more})")
}

/// How a run says the shared app is gone, often because the request closed it.
pub const APP_CLOSED: &str = "The app you shared has closed.";
pub const APP_HIDDEN: &str = "The window you shared is minimized or closed, so Freefall can no longer see it.";
/// Once the app is gone the brain may still have an answer on the way. After
/// this long without a word from it, there is none.
const LAST_WORD: Duration = Duration::from_secs(30);
/// Tries for the first picture of a shared app, and the time between two: its
/// window may still be opening.
const FIRST_FRAME_TRIES: usize = 4;
const FIRST_FRAME_POLL: Duration = Duration::from_millis(250);
/// Brain errors that end a task (its status, and the errors around one). A
/// session's other errors, such as `audio`, say nothing about why it stopped.
const TASK_FAILURE: [&str; 9] = [
    "error",
    "task",
    "timeout",
    "instant",
    "max_turns",
    "stuck",
    "unverified",
    "agent_acting",
    "acting_lock",
];
/// Brain errors that refuse the request itself: the model has no key, a
/// scripted demo model was asked to act outside dry-run, or the model spec
/// can never work (a vendor with no model, public #2487), or every item of
/// a checklist is already checked (public #3591).
/// Push-to-talk failures end the run too: nothing was transcribed, so no task will come.
const REFUSED_REQUEST: [&str; 7] = [
    "missing_key",
    "dry_run_only",
    "bad_config",
    "nothing_to_do",
    "audio",
    "audio_empty",
    "audio_busy",
];
/// The prefix of a confirmation question on stdout (the tray looks for it).
pub const CONFIRM_PREFIX: &str = "confirm-request:";
/// What a run without `--text` prints: it captured nothing.
pub const NO_SCREEN_SENT: &str = "connected, no screen sent (no --text: connection check only)";
/// Printed for a brain this launch did not start: it holds no token we
/// gave it, so it cannot prove what it is.
pub const NOT_VERIFIED: &str = "brain not verified: this launch did not start the brain";

/// The binaries' exit code for a run: 0 when the task finished (or there was
/// no task, only a connection check), 3 when another Freefall's brain refused
/// the run, 1 with the reason on stderr otherwise.
/// Lines already went to stdout, so a failed task still shows its results.
pub fn exit_code(result: Result<(), String>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("error: {e}");
            if e.starts_with(ANOTHER_FREEFALL) {
                ANOTHER_FREEFALL_EXIT
            } else {
                1
            }
        }
    }
}

/// The exit code when another Freefall's brain refused this run: the Start
/// menu entry tells the user to close that Freefall instead of starting a
/// second brain that cannot get the port.
pub const ANOTHER_FREEFALL_EXIT: i32 = 3;

pub fn main(client_name: &str, real: fn() -> Result<Backends, String>) -> i32 {
    let a = match cli_args(client_name) {
        Ok(a) => a,
        Err(code) => return code,
    };
    let backends = if a.fake {
        fakes::backends(a.private.as_ref().map(|_| FAKE_TARGET)).0
    } else {
        match real() {
            Ok(b) => b,
            Err(e) => {
                eprintln!("{e}");
                return 2;
            }
        }
    };
    let mut hooks = RunHooks::fake();
    if !a.fake {
        hooks.consent = Some(consent::Gate::terminal(a.yes));
    }
    exit_code(run_with_output(client_name, &a, backends, hooks, |line| {
        println!("{line}")
    }))
}

/// What an OS binary adds to [`run`]: the real Private-mode target and the
/// user-input monitor (low-level hooks on Windows).
pub struct RunHooks {
    /// The app instance `--private NAME` binds to.
    pub target: TargetBinding,
    /// User input from the OS monitor. The session owns it and polls it
    /// between brain messages and before every command (Esc twice stops
    /// everything, other input takes over).
    pub user_events: UserMonitor,
    /// The consent step before the first frame. None only for `--fake`
    /// runs, which send the fixture frame, never this computer's screen.
    pub consent: Option<consent::Gate>,
    /// The owner token of the brain this run started itself (Windows starts
    /// the bundled brain). None: the token a launcher put in the environment
    /// for this brain URL, if any (`owner::from_env`).
    pub owner_token: Option<String>,
    /// Opens the microphone for `--voice` and `--live` (after consent).
    pub mic: Option<OpenMic>,
    /// Plays the Live model's voice (`--live --speak`).
    pub speaker: Option<AudioSink>,
    /// Lines from the launcher. None: stdin, read once a run needs it.
    pub control: Option<Control>,
    /// Launches apps, folders and URLs for `open` lines in Drive mode.
    pub opener: Option<crate::session::Opener>,
    /// A self-hosted vendor and the address the launcher gave its own brain
    /// for it. The brain got it in its own environment, not in this one.
    pub base_url: Option<(&'static str, String)>,
    /// Polled between brain messages: true once a window of the target was
    /// mapped or unmapped since the last poll (X11: minimized, or moved to
    /// another desktop). The run captures at once instead of at the next
    /// regular check, so a hidden window's hold reaches the brain within a
    /// read, not up to a second later (public #3401). None: regular checks only.
    pub window_changed: Option<WindowChanged>,
}

/// See [`RunHooks::window_changed`].
pub type WindowChanged = Box<dyn FnMut() -> bool>;

impl RunHooks {
    /// The hooks of a `--fake` run: the fake target, no user input, no
    /// consent step.
    pub fn fake() -> Self {
        RunHooks {
            target: FAKE_TARGET,
            user_events: Box::new(Vec::new),
            consent: None,
            owner_token: None,
            mic: None,
            speaker: None,
            control: None,
            opener: None,
            base_url: None,
            window_changed: None,
        }
    }
}

/// Connect, send one request, answer the brain until the task ends or time is up.
/// A timeout or a task the brain stopped is an error; its lines are dropped
/// (the binaries use [`run_with_output`], which prints them first).
pub fn run(client_name: &str, a: &Args, backends: Backends) -> Result<Vec<String>, String> {
    run_with(client_name, a, backends, RunHooks::fake())
}

/// [`run`] with a real target and a user-input monitor.
pub fn run_with(client_name: &str, a: &Args, backends: Backends, hooks: RunHooks) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    run_with_output(client_name, a, backends, hooks, |line| lines.push(line))?;
    Ok(lines)
}

/// [`run_with`] that hands each line to `output` as it comes, so command
/// results and replies stay visible even when the task fails.
pub fn run_with_output(
    client_name: &str,
    a: &Args,
    backends: Backends,
    hooks: RunHooks,
    output: impl FnMut(String),
) -> Result<(), String> {
    run_with_ui(client_name, a, backends, hooks, UiHooks::default(), output)
}

/// What an app UI adds to a run: a view of the session (labels, speech,
/// drawings, confirmations) and the user's answers. Without it a run is the
/// headless one: confirmations are denied.
#[derive(Default)]
pub struct UiHooks {
    pub observer: Option<UiObserver>,
    /// Set with `answers` to ask the user instead of denying.
    pub answers: Option<AnswerSource>,
    /// A voice session: no typed request; push-to-talk audio comes from here.
    pub audio: Option<AudioSource>,
    /// The user's explicit, revocable consent to Drive mode (the app's
    /// Settings). The bare CLIs never set it and still refuse Drive.
    pub drive_consent: bool,
    /// The user's local memory, for the planner (`memory.set`).
    pub memory: Option<String>,
}

/// [`run_with_output`] with a UI attached. The owner proof and the consent
/// step are `hooks.owner_token` and `hooks.consent`, as for the binaries.
pub fn run_with_ui(
    client_name: &str,
    a: &Args,
    backends: Backends,
    mut hooks: RunHooks,
    ui: UiHooks,
    mut output: impl FnMut(String),
) -> Result<(), String> {
    // Don't submit a task the client would abandon at once.
    if a.text.is_some() && a.seconds == 0 {
        return Err(TASK_TIMEOUT.into());
    }
    let mut cfg = ClientConfig::new(client_name);
    // A brain this launch started proves its token before anything is sent
    // (Session::start fails otherwise); any other brain is named unverified.
    cfg.owner_token = hooks.owner_token.clone().or_else(|| owner::from_env(&a.brain));
    let verified = cfg.owner_token.is_some();
    cfg.mode = a.mode;
    cfg.drive_consent = a.drive_consent;
    cfg.live = a.live;
    cfg.voice_out = a.live && a.speak && hooks.speaker.is_some();
    cfg.hide_password_managers = !a.show_password_managers;
    if let Some(name) = &a.private {
        // Select once. Capture still checks the bound instance on every frame.
        let display = if picks_private_display(cfg.platform.as_deref()) {
            match backends.capture.displays().as_slice() {
                [] => return Err("no display".into()),
                [only] => only.id,
                displays => startup_private_display(
                    cfg.platform.as_deref(),
                    hooks.target,
                    displays,
                    &backends.capture.windows(),
                )
                .ok_or_else(|| format!("no visible window of {name:?} on any display"))?,
            }
        } else {
            1
        };
        cfg.scope = CaptureScope::Private {
            display,
            binding: hooks.target,
            name: name.clone(),
        };
    } else if let Some(display) = a.display {
        // Never another screen than the one asked for. A run that only checks
        // the connection captures nothing and may have the fake backends.
        let captures = a.text.is_some() || a.voice.is_some() || a.live || ui.audio.is_some();
        if captures && backends.capture.display_bounds(display).is_none() {
            return Err(no_such_display(display, &backends.capture.displays()));
        }
        cfg.scope = CaptureScope::FullScreen { display };
    }
    let t = WsTransport::connect(&a.brain, Duration::from_secs(5))?;
    let windows_probe = a.fake && a.text.is_none() && cfg.platform.as_deref() == Some("windows");
    let mut c = Client::new(cfg, t, backends);
    c.cfg.drive_consent = ui.drive_consent || a.drive_consent;
    let voice = ui.audio.is_some() && a.text.is_none();
    c.set_user_monitor(hooks.user_events);
    let terminal = ui.observer.is_none();
    if let Some(o) = ui.observer {
        c.set_observer(o);
    }
    if let Some(audio) = ui.audio {
        c.set_audio_source(audio);
    }
    if let Some(answers) = ui.answers {
        c.cfg.confirm = crate::safety::ConfirmPolicy::Ask;
        c.set_answer_source(answers);
    }
    let created = c.start(Duration::from_secs(5))?;
    // The Windows Start menu check shows its stdout: only the missing key
    // hint, nothing else, and like any bare launch it sends no frame.
    if windows_probe {
        if let Some(env) = created.missing_key_env.as_deref() {
            output(missing_key_fix(env, c.cfg.platform.as_deref(), key_set_here(env)));
        }
        return Ok(());
    }
    output(format!("session {} with {}", created.session, created.brain));
    if verified {
        output("brain verified: it is the brain this launch started".into());
    } else {
        output(format!("{NOT_VERIFIED} at {}", a.brain));
    }
    let given = hooks.base_url.take();
    let base_url = |vendor: &str| match &given {
        Some((name, url)) if *name == vendor => Some(url.clone()),
        _ => disclosure::env_base_url(vendor),
    };
    // A brain on another machine gets every frame: named, never "this computer".
    output(disclosure::line_for(&created, &base_url, &a.brain));
    // Only now: the user has accepted who receives what, and before any request.
    if let Some(memory) = &ui.memory {
        c.send_memory(memory)?;
    }
    // No request, no frame: a bare launch (the Linux menu entry, the Windows
    // Start menu check) only checks the connection and sends no frame. The
    // binaries give such a run the fake backends, so no screen backend (on
    // Wayland, the screen-share dialog) is even opened.
    if a.text.is_none() && a.voice.is_none() && !a.live && !voice {
        output(NO_SCREEN_SENT.into());
        return Ok(());
    }
    // The brain has no key for its model: say how to fix it first, before the
    // consent question and the first capture (public #2555), instead of only
    // after both. The run goes on: instant commands ("scroll down", "type
    // hi") need no model, and the brain runs them without a key; any other
    // request ends with the brain's missing_key error, as before.
    if let Some(env) = created.missing_key_env.as_deref() {
        output(missing_key_fix(env, c.cfg.platform.as_deref(), key_set_here(env)));
    }
    // Real runs: the user accepts the recipients before the first frame.
    if let Some(gate) = &mut hooks.consent {
        // A brain on another machine receives the screen itself, and its
        // servers are not on this computer whatever it reports.
        let recipients = disclosure::recipients_for(&created, &base_url, &a.brain);
        // Keep reading the socket while the user reads the question: the
        // brain's keepalive closed a session left unread for about 40 s
        // (public #2555). Nothing read here is acted on before the yes.
        gate.check(&recipients, &mut output, &mut || c.keep_alive(KEEP_ALIVE_READ))?;
    }
    // Stdin lines: the end of a push to talk or of Live, and confirmation
    // answers. Read only after consent, which may read stdin itself.
    let needs_control = a.confirm_ask || a.voice == Some(Voice::Mic) || (a.live && a.voice.is_none());
    let control = hooks
        .control
        .take()
        .or_else(|| needs_control.then(Control::stdin))
        .map(Rc::new);
    if a.confirm_ask
        && let Some(lines) = control.clone()
    {
        c.set_confirmer(Box::new(move |r| ask_confirm(&lines, r)));
    }
    if a.live
        && a.speak
        && let Some(play) = hooks.speaker.take()
    {
        c.set_speaker(play);
    }
    if let Some(open) = hooks.opener.take() {
        c.set_opener(open);
    }
    let sent = first_frame(&mut c)?;
    let why = c.log.last().cloned();
    for line in log_lines("capture", c.log.drain(..)) {
        output(line);
    }
    if !sent && !c.stopped() {
        // A refused first capture (Private-mode plan or guard) used to leave
        // no trace: the run exited 0 with nothing on screen (#793).
        output("first capture sent no frame".into());
        // A model asked about an app it cannot see only guesses. On X11 the
        // app's window may still wait for its first repaint, so that run goes on.
        if let Some(name) = &a.private
            && c.cfg.platform.as_deref() == Some("windows")
        {
            return Err(no_first_frame(name, c.app_hidden(), why.as_deref()));
        }
    }
    let start = Instant::now();
    let mut window_changed = hooks.window_changed.take().unwrap_or_else(|| Box::new(|| false));
    let outcome = if c.stopped() {
        Ok(())
    } else if a.live {
        let mic: OpenMic = match &a.voice {
            Some(Voice::File(path)) => {
                let path = path.clone();
                Box::new(move || voice::file_source(&path))
            }
            _ => hooks.mic.take().ok_or("this client has no microphone backend")?,
        };
        live(&mut c, a, mic, control.as_deref(), &mut output, || start.elapsed())
    } else {
        match &a.voice {
            Some(v) => {
                let mut source = match v {
                    Voice::File(path) => {
                        output(format!("voice: sending {path} as push to talk"));
                        voice::file_source(path)?
                    }
                    Voice::Mic => {
                        let open = hooks.mic.take().ok_or("this client has no microphone backend")?;
                        let source = open()?;
                        output("voice: listening; speak, then press Enter to send (Esc twice cancels)".into());
                        source
                    }
                };
                talk(&mut c, &mut source, control.as_deref(), &mut output)?;
            }
            None if voice => {}
            None => c.send_text(a.text.as_deref().unwrap_or_default())?,
        }
        if c.stopped() {
            Ok(())
        } else {
            wait_for_task_watching(
                &mut c,
                Duration::from_secs(a.seconds),
                || start.elapsed(),
                &mut *window_changed,
                &mut output,
                a.voice.is_some() || voice,
            )
            .map_err(|e| {
                if e == TASK_TIMEOUT {
                    timed_out(a.seconds, terminal)
                } else {
                    e
                }
            })
        }
    };
    // Exit: let go of anything the agent still holds (the Drop does it too,
    // for error paths; this one reports what was released).
    let released = c.release_input();
    for r in &c.results {
        output(result_line(r));
    }
    for s in &c.said {
        output(format!("say: {s}"));
    }
    if let Some(line) = stopped_line(&c) {
        output(line);
    }
    if !released.is_empty() {
        output(format!("released: {}", released.join(", ")));
    }
    // Windows Background input refusals, one hint per command (public #900).
    for hint in c.refusal_hints() {
        output(hint);
    }
    // The rest of the session log: capture refusals, brain errors,
    // confirmations and release failures (public #907, #806).
    for line in log_lines("log", c.log.drain(..)) {
        output(line);
    }
    outcome.and_then(|()| lost_monitor(&c))
}

/// The first capture. One of a shared app is tried a few times.
fn first_frame<T: Transport>(c: &mut Client<T>) -> Result<bool, String> {
    let tries = match c.cfg.scope {
        CaptureScope::Private { .. } if c.cfg.platform.as_deref() == Some("windows") => FIRST_FRAME_TRIES,
        _ => 1,
    };
    for n in 1..=tries {
        c.poll_user()?;
        if c.stopped() {
            return Ok(false);
        }
        if c.capture_once()? {
            return Ok(true);
        }
        if n < tries && !c.stopped() {
            std::thread::sleep(FIRST_FRAME_POLL);
        }
    }
    Ok(false)
}

fn no_first_frame(name: &str, hidden: bool, why: Option<&str>) -> String {
    if hidden {
        return format!("no visible window of {name:?} to look at, so nothing was asked; open it and run this again");
    }
    let why = why.map_or("the capture failed", |w| w.strip_prefix("no frame: ").unwrap_or(w));
    format!("Freefall could not take a picture of {name:?}, so nothing was asked: {why}")
}

/// The exit line for a run that Esc twice or a lost input monitor stopped.
fn stopped_line<T: Transport>(c: &Client<T>) -> Option<String> {
    c.stopped()
        .then(|| format!("stopped: {}", c.stop_reason().unwrap_or("Esc pressed twice")))
}

/// A run that a lost input monitor stopped has failed. The user's own Esc
/// twice has not.
fn lost_monitor<T: Transport>(c: &Client<T>) -> Result<(), String> {
    match c.stop_reason() {
        Some(MONITOR_LOST) if c.stopped() => Err(MONITOR_LOST.into()),
        _ => Ok(()),
    }
}

/// The line reached the app; `say` and `wait` do not. An app that quits inside
/// its own Exit button never answers the press, so that comes back as a failed act.
fn reached_the_app(r: &CommandResult) -> bool {
    let nothing = |o: &serde_json::Value| matches!(o["via"].as_str(), Some("noop" | "dry-run"));
    match &r.error {
        None => r.ok && !r.observed.as_ref().is_some_and(nothing),
        Some(e) => e.starts_with("uia: act:"),
    }
}

/// How a run ends once nothing of the shared app is left to see. "Close
/// Notepad" did what was asked, so after a line that reached the app this is
/// no error; it is said, and the result lines tell what was done.
fn end_without_app<T: Transport>(c: &mut Client<T>, why: &str) -> Result<(), String> {
    if c.results.iter().any(reached_the_app) {
        c.said.push(why.into());
        return Ok(());
    }
    Err(why.into())
}

/// One confirmation: the question on stdout, the answer from the launcher
/// (or the terminal). Only `yes` approves; silence until the brain's
/// countdown runs out is a no.
fn ask_confirm(lines: &Control, r: &crate::protocol::ConfirmRequest) -> bool {
    use std::io::Write;
    println!(
        "{CONFIRM_PREFIX} {} (type yes and Enter within {:.0} s to allow it; anything else denies)",
        r.summary.replace(['\r', '\n'], " "),
        r.countdown_s
    );
    let _ = std::io::stdout().flush();
    let wait = Duration::from_secs_f64((r.countdown_s - 1.0).clamp(1.0, 300.0));
    let approved = lines.line_within(wait).is_some_and(|l| voice::approves(&l));
    println!("confirm: {}", if approved { "allowed" } else { "denied" });
    approved
}

/// Stream a push to talk until the source ends, a control line comes (Enter),
/// Esc twice, or [`voice::MAX_TALK`]; then `input.audio.end`. The brain
/// transcribes it and starts the task.
fn talk<T: Transport>(
    c: &mut Client<T>,
    source: &mut voice::AudioSource,
    control: Option<&Control>,
    output: &mut impl FnMut(String),
) -> Result<(), String> {
    let start = Instant::now();
    let (mut samples, mut peak) = (0usize, 0f32);
    let mut last_frame = Duration::ZERO;
    let mut send = |c: &mut Client<T>, chunk: &voice::Chunk| -> Result<(), String> {
        samples += chunk.samples.len();
        peak = peak.max(voice::level(&chunk.samples));
        c.send_audio(&chunk.samples)
    };
    loop {
        let chunk = source()?;
        send(c, &chunk)?;
        if chunk.done {
            break;
        }
        if control.is_some_and(|l| l.try_line().is_some()) {
            send(c, &source()?)?; // what the microphone still held
            break;
        }
        if start.elapsed() >= voice::MAX_TALK {
            output(format!("voice: cut at {} s", voice::MAX_TALK.as_secs()));
            break;
        }
        c.poll_user()?;
        if c.stopped() {
            let why = c.stop_reason().unwrap_or("Esc pressed twice").to_string();
            output(format!("voice: cancelled ({why}); nothing was transcribed"));
            return Ok(());
        }
        c.pump(Duration::from_millis(20))?;
        if start.elapsed().saturating_sub(last_frame) >= Duration::from_secs(1) {
            c.capture_once()?;
            last_frame = start.elapsed();
        }
    }
    c.end_audio()?;
    let secs = samples as f64 / voice::RATE as f64;
    output(format!("voice: sent {secs:.1} s of audio, transcribing"));
    if samples > 0 && peak < 0.002 {
        output("voice: the microphone sent near silence; check the input device and its volume".into());
    }
    Ok(())
}

/// Live: the screen and the microphone stream to the Live model, which
/// talks back (transcripts, and its voice with `--speak`) and acts through
/// the same commands as a task, until Enter, Esc twice, the brain ends it, or
/// `--seconds`.
fn live<T: Transport>(
    c: &mut Client<T>,
    a: &Args,
    open: OpenMic,
    control: Option<&Control>,
    output: &mut impl FnMut(String),
    mut elapsed: impl FnMut() -> Duration,
) -> Result<(), String> {
    c.live_start(a.live_provider.clone(), a.speak)?;
    let deadline = Instant::now() + Duration::from_secs(30);
    let fps = loop {
        if Instant::now() >= deadline {
            return Err("live did not start: no live.state from the brain".into());
        }
        match c.pump(Duration::from_millis(200))? {
            Some(BrainEvent::LiveState(s)) if s.on => {
                output(format!(
                    "live: on with {} (Enter or Esc twice stops)",
                    s.provider.as_deref().unwrap_or("the brain's Live model")
                ));
                break s.fps.filter(|f| *f > 0.0).unwrap_or(1.0).min(4.0);
            }
            Some(BrainEvent::LiveState(s)) => {
                return Err(format!(
                    "live did not start: {}",
                    s.error.as_deref().unwrap_or("the brain turned it off")
                ));
            }
            _ => {}
        }
    };
    let mut mic = open()?;
    let budget = Duration::from_secs(a.seconds);
    let every = Duration::from_secs_f64(1.0 / fps);
    let (mut last_frame, mut mic_done_at) = (Duration::ZERO, None);
    let mut ended_by_brain = false;
    loop {
        let now = elapsed();
        if now >= budget || control.is_some_and(|l| l.try_line().is_some()) {
            break;
        }
        // A file that played out: give the model a few seconds to answer.
        if mic_done_at.is_some_and(|t: Duration| now.saturating_sub(t) >= Duration::from_secs(8)) {
            break;
        }
        let chunk = mic()?;
        c.send_audio(&chunk.samples)?;
        if chunk.done && mic_done_at.is_none() {
            mic_done_at = Some(now);
        }
        c.poll_user()?;
        if c.stopped() {
            let why = c.stop_reason().unwrap_or("Esc pressed twice").to_string();
            output(format!("live: stopped ({why})"));
            return Ok(());
        }
        match c.pump(Duration::from_millis(20))? {
            Some(BrainEvent::LiveTranscript(t)) if t.is_final != Some(false) => {
                let who = if t.role == "user" { "you" } else { "live" };
                output(format!("{who}: {}", t.text));
            }
            Some(BrainEvent::LiveState(s)) if !s.on => {
                output(format!(
                    "live: off{}",
                    s.error.map(|e| format!(" ({e})")).unwrap_or_default()
                ));
                ended_by_brain = true;
                break;
            }
            Some(BrainEvent::Say(s)) => output(format!("say: {}", s.text)),
            Some(BrainEvent::Error(e)) => output(format!("brain error {}: {}", e.code, e.message)),
            _ => {}
        }
        if elapsed().saturating_sub(last_frame) >= every {
            c.capture_once()?;
            last_frame = elapsed();
        }
    }
    if !ended_by_brain {
        c.live_stop()?;
        // The brain says live.state off; read it so the run ends cleanly.
        let until = Instant::now() + Duration::from_secs(3);
        while Instant::now() < until {
            if let Some(BrainEvent::LiveState(s)) = c.pump(Duration::from_millis(100))?
                && !s.on
            {
                break;
            }
        }
        output("live: off".into());
    }
    Ok(())
}

/// What a dry-run result line says: the line was only planned.
pub const DRY_RUN_NOTE: &str =
    "dry run: nothing was typed, clicked or pressed (add --mode background --private APP to act)";

/// The most planned steps one result line shows.
const PLANNED_MAX: usize = 12;

/// The steps a dry run planned for one command (`plan.rs`), for its result
/// line. Typed text is only its length there; a single character pressed
/// without a shortcut key held is typed text too, so it is not named either.
fn planned_steps(observed: &serde_json::Value) -> String {
    let steps: Vec<&str> = observed["planned"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s.as_str())
        .collect();
    let mut held = Vec::new();
    let mut shown: Vec<String> = Vec::new();
    for step in &steps {
        let (what, key) = step.split_once(' ').unwrap_or((step, ""));
        let named = key.chars().count() > 1;
        if ["key_down", "key_up"].contains(&what) && !named && held.is_empty() {
            shown.push(format!("{what} (a character)"));
        } else {
            shown.push(step.to_string());
        }
        match what {
            "key_down" if named && !key.contains("shift") => held.push(key),
            "key_up" => held.retain(|k| *k != key),
            _ => {}
        }
    }
    let more = shown.len().saturating_sub(PLANNED_MAX);
    shown.truncate(PLANNED_MAX);
    let mut line = shown.join(", ");
    if more > 0 {
        line.push_str(&format!(" and {more} more"));
    }
    line
}

/// One command's line for the terminal: its id, ok, and the error, or for a
/// line dry-run only planned, the steps and that nothing reached the app. A
/// bare `ok=true` read as typed when nothing was (public #3003, #2809).
fn result_line(r: &crate::protocol::CommandResult) -> String {
    let observed = |key: &str| r.observed.as_ref().and_then(|o| o.get(key));
    let planned_only = r.ok && observed("via").and_then(|v| v.as_str()) == Some("dry-run");
    if r.ok && observed("verified").and_then(|v| v.as_bool()) == Some(false) {
        // Typed, but the text could not be read back (public #3454).
        let why = observed("unverified").and_then(|v| v.as_str()).unwrap_or("unknown");
        return format!("{} ok=true {UNVERIFIED_NOTE} ({why})", r.cmd_id);
    }
    if planned_only {
        let steps = r.observed.as_ref().map(planned_steps).unwrap_or_default();
        let planned = if steps.is_empty() {
            steps
        } else {
            format!("planned: {steps}. ")
        };
        return format!("{} ok=true {planned}{DRY_RUN_NOTE}", r.cmd_id);
    }
    format!("{} ok={} {}", r.cmd_id, r.ok, r.error.as_deref().unwrap_or_default())
}

/// What a result line says when the typed text could not be read back.
pub const UNVERIFIED_NOTE: &str = "typed, but not verified: the app's text could not be read back";

/// How long one keepalive read waits while the consent question is open.
const KEEP_ALIVE_READ: Duration = Duration::from_millis(100);

/// How to set the model key the brain is missing. Only a plain variable name
/// is printed; anything else the brain reports becomes a generic name.
/// `set_here`: this client's own environment has the key, so the brain is
/// one that started before it was set (or in another shell): setting it
/// again would change nothing, so the line says to restart that brain
/// (user video, triage 13b).
fn missing_key_fix(env: &str, platform: Option<&str>, set_here: bool) -> String {
    let plain = !env.is_empty() && env.len() <= 128 && env.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let name = if plain { env } else { "the model API key" };
    if plain && set_here {
        let restart = if platform == Some("windows") {
            "Close the \"Freefall brain\" window (or press Ctrl+C where freefall-brain runs), then start Freefall again."
        } else {
            "Stop the brain (Ctrl+C in its terminal), then start it again from this terminal."
        };
        return format!(
            "Missing model key. This terminal has {name}, but the brain does not: it was started before {name} was set, or in another terminal. {restart}"
        );
    }
    if platform == Some("windows") || !plain {
        format!(
            "Missing model key. Set {name} in your user environment variables, then restart the brain and Freefall."
        )
    } else {
        format!(
            "Missing model key. Run export {name}=<your key>, then restart the brain and Freefall from that terminal."
        )
    }
}

/// Whether this process has `env` set to something (the value is never read
/// further).
fn key_set_here(env: &str) -> bool {
    std::env::var_os(env).is_some_and(|v| !v.is_empty())
}

/// Session log lines for the terminal, each with `prefix`. A run whose
/// target stays hidden logs the same refusal on every capture, so repeats
/// in a row print once with a count.
pub fn log_lines(prefix: &str, log: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut runs: Vec<(String, usize)> = Vec::new();
    for line in log {
        match runs.last_mut() {
            Some((last, n)) if *last == line => *n += 1,
            _ => runs.push((line, 1)),
        }
    }
    runs.into_iter()
        .map(|(line, n)| match n {
            1 => format!("{prefix}: {line}"),
            n => format!("{prefix}: {line} (x{n})"),
        })
        .collect()
}

/// The tasks this run's request became: the ones the user started, whatever
/// the brain announces. A task the model added while it planned
/// (`task add ...`) is never one, so its done does not end the run.
/// A brain that sends no origin: only the first task announced, as before.
#[derive(Default)]
struct OwnTasks(Vec<serde_json::Value>);

impl OwnTasks {
    /// Whether `t` is one of the request's own tasks (and remember it if new).
    fn is_own(&mut self, t: &crate::protocol::TaskUpdated) -> bool {
        if self.0.contains(&t.task_id) {
            return true;
        }
        let own = match t.origin.as_deref() {
            Some("model") => false,
            Some(_) => true,
            None => self.0.is_empty(),
        };
        if own {
            self.0.push(t.task_id.clone());
        }
        own
    }
}

/// Answer the brain until the request's own tasks end. `Ok` when they are done
/// or the user pressed Esc twice (their own stop, reported as a line); an
/// error when the brain stopped one or `budget` ran out. Another task's done
/// or stop never ends the run. Polls take the remaining budget, so a huge
/// `--seconds` never overflows an `Instant`.
///
/// A request can be a task list (the brain's tasks/queue.py): the run ends
/// when no task of the user's is left, each one gets the whole `budget`, and
/// one that was stopped makes the run an error, with the brain's own reason
/// when it gave one.
///
/// Once the shared app has closed there are no more pictures, but the brain
/// still gets to say what it found out and to end the task itself.
///
/// Captures as soon as `window_changed` says a window of the target was
/// mapped or unmapped ([`RunHooks::window_changed`]).
fn wait_for_task_watching<T: Transport>(
    c: &mut Client<T>,
    budget: Duration,
    mut elapsed: impl FnMut() -> Duration,
    window_changed: &mut dyn FnMut() -> bool,
    output: &mut impl FnMut(String),
    spoken: bool,
) -> Result<(), String> {
    // Allow one repaint at the 4 fps cadence of the Swift and Python clients.
    const REPAINT: Duration = Duration::from_millis(250);
    const PERIOD: Duration = Duration::from_secs(1);
    let mut response: Option<Duration> = None;
    let mut regular = PERIOD;
    let mut last_frame = Duration::ZERO;
    let mut title = String::new();
    let mut label = String::new();
    let mut open = Vec::new(); // the user's tasks that have not ended
    let mut any_stopped = false;
    let mut failure: Option<String> = None; // the brain's last error about a task
    let mut why_stopped: Option<String> = None; // that of the first task stopped
    // The app is gone, and when the brain last sent something since then.
    let mut gone: Option<Duration> = None;
    let mut since = Duration::ZERO; // when the task running now could start
    let mut own = OwnTasks::default();
    loop {
        let now = elapsed();
        let remaining = budget.saturating_sub(now.saturating_sub(since));
        if remaining.is_zero() {
            break;
        }
        c.poll_user()?;
        if c.stopped() {
            return Ok(());
        }
        if let Some(why) = c.audio_error.take() {
            // Nothing was heard, or the brain was busy: the voice session ends here.
            return Err(why);
        }
        // Coalesce a burst after its latest action. Let the regular check wait
        // at most one repaint, and never capture two frames back to back.
        let due = |response: Option<Duration>| {
            response
                .unwrap_or(regular)
                .min(regular.saturating_add(REPAINT))
                .max(last_frame.saturating_add(REPAINT))
        };
        let timeout = remaining.min(due(response).saturating_sub(now));
        let event = c.pump(timeout.min(Duration::from_millis(100)))?;
        if c.stopped() {
            return Ok(()); // Esc twice while a batch ran
        }
        let heard = event.is_some();
        if matches!(&event, Some(BrainEvent::TaskUpdated(t)) if t.state == "active") {
            failure = None;
        }
        match event {
            Some(BrainEvent::Label(l)) if l.label != label => {
                label = l.label.clone();
                output(format!("state: {label}"));
                // A spoken "stop" (in any language) stops like Esc twice and
                // starts nothing: the brain goes back to Paused before any task.
                if spoken && title.is_empty() && label == "Paused" {
                    output("voice: heard \"stop\"; nothing started".into());
                    return Ok(());
                }
            }
            Some(BrainEvent::TaskUpdated(t)) if own.is_own(&t) => {
                // What the brain understood (a spoken task's transcript, for one).
                if !t.title.is_empty() && t.title != title && t.state != "queued" {
                    title = t.title.clone();
                    output(format!("task: {title}"));
                }
                open.retain(|id| *id != t.task_id);
                if matches!(t.state.as_str(), "done" | "stopped") {
                    if t.state == "stopped" {
                        any_stopped = true;
                        why_stopped = why_stopped.or(failure.take());
                    }
                    if !open.is_empty() {
                        since = elapsed();
                    } else if any_stopped {
                        if c.app_closed() {
                            return end_without_app(c, APP_CLOSED);
                        }
                        if let Some(why) = why_stopped {
                            return Err(why);
                        }
                        if c.app_hidden() {
                            return end_without_app(c, APP_HIDDEN);
                        }
                        return Err("task stopped".into());
                    } else {
                        return Ok(());
                    }
                } else {
                    open.push(t.task_id);
                }
            }
            // The brain refused the request before any task existed: no task
            // will ever end, so stop now with its words instead of waiting
            // out --seconds and saying "timed out".
            Some(BrainEvent::Error(e)) if REFUSED_REQUEST.contains(&e.code.as_str()) => return Err(e.message),
            Some(BrainEvent::Error(e)) if TASK_FAILURE.contains(&e.code.as_str()) && !e.message.trim().is_empty() => {
                failure = Some(without_typed_text(&e.message));
            }
            _ => {}
        }
        // A read can cross both the refresh interval and the task timeout.
        let now = elapsed();
        if now.saturating_sub(since) >= budget {
            break;
        }
        if let Some(last) = &mut gone {
            if heard {
                *last = now;
            } else if now.saturating_sub(*last) >= LAST_WORD {
                break;
            }
        }
        let actions = c.take_background_actions();
        if actions != 0 {
            // In a burst the first visible change can belong to the preceding
            // command. Give the last one a second frame interval to show up.
            let delay = if actions > 1 || response.is_some() {
                REPAINT * 2
            } else {
                REPAINT
            };
            response = Some(now.saturating_add(delay));
        }
        if window_changed() {
            // Minimized or moved away: the capture finds no window and sends
            // the hold. Still never two frames back to back (`due`).
            response = Some(response.map_or(now, |at| at.min(now)));
        }
        if now >= due(response) {
            c.poll_user()?;
            if c.stopped() {
                return Ok(());
            }
            if gone.is_none() {
                let captured = c.capture_once();
                if c.stopped() {
                    return Ok(());
                }
                if c.app_closed() {
                    gone = Some(now);
                } else {
                    captured?;
                }
            }
            // A regular capture may have preceded the last action's repaint.
            response = response.filter(|at| *at > now);
            last_frame = elapsed();
            if now >= regular {
                regular = last_frame.saturating_add(PERIOD);
            }
        }
    }
    if gone.is_some() {
        return end_without_app(c, APP_CLOSED);
    }
    Err(TASK_TIMEOUT.into())
}

/// [`wait_for_task_watching`] with regular checks only.
#[cfg(test)]
fn wait_for_task<T: Transport>(
    c: &mut Client<T>,
    budget: Duration,
    elapsed: impl FnMut() -> Duration,
    output: &mut impl FnMut(String),
    spoken: bool,
) -> Result<(), String> {
    wait_for_task_watching(c, budget, elapsed, &mut || false, output, spoken)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_lines_prefix_each_line_and_count_repeats() {
        // public #907: a hidden Private-mode target logs one refusal per
        // capture; the exit print says it once with a count.
        let log = [
            "no frame: NoTargetWindow",
            "no frame: NoTargetWindow",
            "brain error x: y",
            "no frame: NoTargetWindow",
        ];
        assert_eq!(
            log_lines("log", log.map(String::from)),
            [
                "log: no frame: NoTargetWindow (x2)",
                "log: brain error x: y",
                "log: no frame: NoTargetWindow",
            ]
        );
        assert!(log_lines("capture", Vec::new()).is_empty());
    }

    #[test]
    fn a_session_with_an_owner_token_needs_the_brains_matching_proof() {
        use crate::protocol::{encode, ev};
        use crate::transport::{Incoming, mem_pair};
        use serde_json::{Value, json};

        let token = "k".repeat(64);
        // `answer`: what the brain puts in owner_proof for the nonce it got.
        let start = |answer: fn(&str, &str) -> Option<String>| {
            let (transport, mut brain) = mem_pair();
            let brain_token = token.clone();
            let brain_side = std::thread::spawn(move || {
                let Ok(Some(Incoming::Text(create))) = brain.recv(Duration::from_secs(5)) else {
                    panic!("no session.create");
                };
                let create: Value = serde_json::from_str(&create).unwrap();
                let data = &create["data"];
                let nonce = data["owner_nonce"].as_str().unwrap().to_string();
                assert_eq!(nonce.len(), 64);
                assert_eq!(
                    data["owner_proof"].as_str().unwrap(),
                    owner::proof(&brain_token, owner::Role::App, &nonce),
                    "the client proves the token, never sends it"
                );
                assert!(!create.to_string().contains(&brain_token));
                let mut created = json!({"session": "s_1", "brain": "test"});
                if let Some(p) = answer(&brain_token, &nonce) {
                    created["owner_proof"] = p.into();
                }
                brain
                    .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
                    .unwrap();
            });
            let mut cfg = ClientConfig::new("test");
            cfg.owner_token = Some(token.clone());
            let mut c = Client::new(cfg, transport, fakes::backends(None).0);
            let result = c.start(Duration::from_secs(5)).map(|_| ());
            brain_side.join().unwrap();
            result
        };
        assert_eq!(start(|t, n| Some(owner::proof(t, owner::Role::Brain, n))), Ok(()));
        let not_ours = Err(crate::session::NOT_OURS.to_string());
        assert_eq!(start(|_, _| None), not_ours, "a brain without the token");
        // The app's proof sent back (a replay) is not the brain's.
        assert_eq!(start(|t, n| Some(owner::proof(t, owner::Role::App, n))), not_ours);
    }

    #[test]
    fn nothing_the_brain_sends_before_its_proof_is_acted_on() {
        use crate::protocol::{encode, ev};
        use crate::transport::{Incoming, mem_pair};
        use serde_json::{Value, json};

        let token = "k".repeat(64);
        let (transport, mut brain) = mem_pair();
        let brain_token = token.clone();
        let brain_side = std::thread::spawn(move || {
            let Ok(Some(Incoming::Text(create))) = brain.recv(Duration::from_secs(5)) else {
                panic!("no session.create");
            };
            let create: Value = serde_json::from_str(&create).unwrap();
            let nonce = create["data"]["owner_nonce"].as_str().unwrap().to_string();
            // Before session.created: a click, an element query and a
            // confirmation. A brain that is not ours must not get any of them run.
            let click = json!({"cmds": [{"cmd_id": "c_1", "line": "click 10 10", "mode": "background"}]});
            brain
                .send_text(encode(ev::COMMANDS, Some("s_1"), 0.0, 1, &click))
                .unwrap();
            let query = json!({"query_id": "q_1"});
            brain
                .send_text(encode(ev::AX_QUERY, Some("s_1"), 0.0, 2, &query))
                .unwrap();
            let confirm = json!({"confirm_id": "k_1", "summary": "send it", "countdown_s": 5.0});
            brain
                .send_text(encode(ev::CONFIRM_REQUEST, Some("s_1"), 0.0, 3, &confirm))
                .unwrap();
            let proof = owner::proof(&brain_token, owner::Role::Brain, &nonce);
            let created = json!({"session": "s_1", "brain": "test", "owner_proof": proof});
            brain
                .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 4, &created))
                .unwrap();
            // Everything the client sent after its session.create.
            let mut sent = Vec::new();
            while let Ok(Some(Incoming::Text(t))) = brain.recv(Duration::from_millis(300)) {
                sent.push(t);
            }
            sent
        });
        let (backends, h) = fakes::backends(Some(FAKE_TARGET));
        let mut cfg = ClientConfig::new("test");
        cfg.owner_token = Some(token);
        cfg.mode = Mode::Background;
        cfg.confirm = crate::safety::ConfirmPolicy::Approve;
        let mut c = Client::new(cfg, transport, backends);
        let created = c.start(Duration::from_secs(5)).unwrap();
        assert_eq!(created.session, "s_1");
        drop(c);
        let sent = brain_side.join().unwrap();
        assert!(sent.is_empty(), "nothing went back to the brain: {sent:?}");
        assert!(h.posted.borrow().is_empty(), "no input was posted");
        assert!(h.ax_reads.borrow().is_empty(), "no element table was read");
    }

    #[test]
    fn voice_live_and_confirm_flags() {
        let v = parse_args(&s(&["--voice"])).unwrap();
        assert_eq!(v.voice, Some(Voice::Mic));
        let f = parse_args(&s(&["--voice-file", "a.wav", "--confirm", "ask"])).unwrap();
        assert!(f.voice == Some(Voice::File("a.wav".into())) && f.confirm_ask);
        assert!(
            parse_args(&s(&["--text", "hi", "--voice"])).is_err(),
            "one task at a time"
        );
        assert!(parse_args(&s(&["--text", "hi", "--live"])).is_err());
        let l = parse_args(&s(&[
            "--live",
            "--live-provider",
            "fake",
            "--speak",
            "--voice-file",
            "a.wav",
        ]))
        .unwrap();
        assert!(
            l.live && l.speak && l.live_provider.as_deref() == Some("fake"),
            "a file stands in for the mic"
        );
        assert!(parse_args(&s(&["--speak"])).is_err(), "--speak goes with --live");
        assert!(parse_args(&s(&["--confirm", "maybe"])).is_err());
        assert!(
            !parse_args(&s(&[])).unwrap().confirm_ask,
            "a client without UI denies by default"
        );
    }

    #[test]
    fn a_confirmer_answers_for_the_user_and_a_stop_denies() {
        use crate::protocol::{encode, ev};
        use crate::transport::{Incoming, mem_pair};
        use serde_json::{Value, json};

        for answer in [true, false] {
            let (transport, mut brain) = mem_pair();
            let brain_side = std::thread::spawn(move || {
                let _create = brain.recv(Duration::from_secs(5)).unwrap();
                let created = json!({"session": "s_1", "brain": "test"});
                brain
                    .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
                    .unwrap();
                let confirm = json!({"confirm_id": "k_1", "summary": "send it", "countdown_s": 5.0});
                brain
                    .send_text(encode(ev::CONFIRM_REQUEST, Some("s_1"), 0.0, 2, &confirm))
                    .unwrap();
                loop {
                    match brain.recv(Duration::from_secs(5)) {
                        Ok(Some(Incoming::Text(t))) => {
                            let v: Value = serde_json::from_str(&t).unwrap();
                            if v["type"] == ev::CONFIRM_REPLY {
                                return v["data"].clone();
                            }
                        }
                        other => panic!("no confirm.reply: {other:?}"),
                    }
                }
            });
            let mut c = Client::new(ClientConfig::new("test"), transport, fakes::backends(None).0);
            let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let log = asked.clone();
            c.set_confirmer(Box::new(move |r| {
                log.borrow_mut().push(r.summary.clone());
                answer
            }));
            c.start(Duration::from_secs(5)).unwrap();
            while let Ok(Some(_)) = c.pump(Duration::from_millis(50)) {}
            let reply = brain_side.join().unwrap();
            assert_eq!(reply, json!({"confirm_id": "k_1", "approved": answer}));
            assert_eq!(*asked.borrow(), ["send it"]);
        }
    }

    #[test]
    fn a_brain_that_serves_another_freefall_is_named_plainly() {
        use crate::session::ANOTHER_FREEFALL;
        assert_eq!(exit_code(Err(ANOTHER_FREEFALL.into())), ANOTHER_FREEFALL_EXIT);
        assert_eq!(exit_code(Err("cannot reach the brain: refused".into())), 1);
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    /// What a stub brain received: frames, and the kinds of text messages.
    struct Received {
        frames: usize,
        kinds: Vec<String>,
    }

    /// A WebSocket brain on a free loopback port that answers
    /// `session.created` with `created` and ends any task at once.
    fn stub_brain(created: serde_json::Value) -> (String, std::thread::JoinHandle<Received>) {
        use crate::protocol::{encode, ev};
        use tungstenite::Message;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/v1/session", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let mut ws = tungstenite::accept(stream).unwrap();
            let mut got = Received {
                frames: 0,
                kinds: Vec::new(),
            };
            while let Ok(msg) = ws.read() {
                match msg {
                    Message::Binary(_) => got.frames += 1,
                    Message::Text(text) => {
                        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
                        let kind = v["type"].as_str().unwrap_or_default().to_string();
                        let reply = match kind.as_str() {
                            ev::SESSION_CREATE => Some(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created)),
                            ev::INPUT_TEXT_APPEND => {
                                let task = serde_json::json!({"task_id": 1, "state": "done", "title": "t"});
                                Some(encode(ev::TASK_UPDATED, Some("s_1"), 1.0, 2, &task))
                            }
                            _ => None,
                        };
                        got.kinds.push(kind);
                        if let Some(reply) = reply {
                            ws.send(Message::text(reply)).unwrap();
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            got
        });
        (url, handle)
    }

    fn anthropic_brain() -> serde_json::Value {
        serde_json::json!({
            "session": "s_1", "brain": "freefall/0.2",
            "provider": "anthropic:claude-sonnet-5", "decider": "local", "stt": "off", "voice_local": false
        })
    }

    /// The hooks of a real run, with a consent gate that answers `answers`
    /// in order and records each question.
    fn real_hooks(
        path: &std::path::Path,
        answers: &[Option<&str>],
    ) -> (RunHooks, std::rc::Rc<std::cell::RefCell<Vec<String>>>) {
        let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = asked.clone();
        let mut answers: Vec<Option<String>> = answers.iter().rev().map(|a| a.map(String::from)).collect();
        let gate = consent::Gate::new(
            Some(path.to_path_buf()),
            false,
            Box::new(move |q: &str, _idle: &mut dyn FnMut()| {
                log.borrow_mut().push(q.to_string());
                answers.pop().flatten()
            }),
        );
        let hooks = RunHooks {
            consent: Some(gate),
            ..RunHooks::fake()
        };
        (hooks, asked)
    }

    fn consent_file(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("freefall-runner-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join(consent::FILE)
    }

    #[test]
    fn a_display_is_chosen_by_its_number() {
        assert_eq!(parse_args(&s(&[])).unwrap().display, None);
        assert_eq!(parse_args(&s(&["--display", "2"])).unwrap().display, Some(2));
        for bad in [
            &["--display", "0"][..],
            &["--display", "two"],
            &["--display", "-1"],
            &["--display"],
        ] {
            assert!(parse_args(&s(bad)).is_err(), "{bad:?}");
        }
        assert!(
            parse_args(&s(&["--display", "1", "--display", "2"]))
                .unwrap_err()
                .contains("more than once")
        );
        assert!(parse_args(&s(&["--display", "2", "--private", "notepad"])).is_err());
    }

    #[test]
    fn a_display_that_is_not_there_ends_the_run_before_anything_is_shared() {
        // The fake desktop has display 1 only; nothing listens at the brain's
        // address, so an error about that would mean the check came too late.
        let a = parse_args(&s(&["--brain", "ws://127.0.0.1:1", "--text", "hi", "--display", "3"])).unwrap();
        let e = run_with_output("test", &a, fakes::backends(None).0, RunHooks::fake(), |_| {}).unwrap_err();
        assert!(
            e.starts_with("display 3 is not connected") && e.contains("Choose one of: 1 ("),
            "{e}"
        );
        // The one that is there is shared, by its number.
        let (url, brain) = stub_brain(anthropic_brain());
        let a = parse_args(&s(&[
            "--brain",
            &url,
            "--text",
            "hi",
            "--display",
            "1",
            "--seconds",
            "1",
        ]))
        .unwrap();
        let _ = run_with_output("test", &a, fakes::backends(None).0, RunHooks::fake(), |_| {});
        assert_eq!(brain.join().unwrap().frames, 1);
    }

    #[test]
    fn a_bare_launch_connects_and_sends_no_frame() {
        // The Linux menu entry runs `freefall` with no arguments: it used to
        // send one full-screen frame before looking at --text.
        let (url, brain) = stub_brain(anthropic_brain());
        let a = parse_args(&s(&["--brain", &url])).unwrap();
        let path = consent_file("bare");
        let (hooks, asked) = real_hooks(&path, &[]);
        let mut out = Vec::new();
        run_with_output("test", &a, fakes::backends(None).0, hooks, |l| out.push(l)).unwrap();
        let got = brain.join().unwrap();
        assert_eq!(got.frames, 0, "{out:?}");
        assert_eq!(got.kinds, [crate::protocol::ev::SESSION_CREATE]);
        assert!(
            out.iter().any(|l| l.starts_with("connected, no screen sent")),
            "{out:?}"
        );
        assert!(asked.borrow().is_empty(), "nothing to consent to");
    }

    #[test]
    fn a_real_run_names_the_recipients_and_waits_for_a_yes_before_the_first_frame() {
        let path = consent_file("ask");
        let args = |url: &str| parse_args(&s(&["--brain", url, "--text", "hi", "--seconds", "5"])).unwrap();

        // No one answers (no terminal): no frame, no request.
        let (url, brain) = stub_brain(anthropic_brain());
        let (hooks, asked) = real_hooks(&path, &[None]);
        let err = run_with_output("test", &args(&url), fakes::backends(None).0, hooks, |_| {}).unwrap_err();
        let got = brain.join().unwrap();
        assert!(err.starts_with("no screen sent"), "{err}");
        assert_eq!(got.frames, 0);
        assert_eq!(got.kinds, [crate::protocol::ev::SESSION_CREATE]);
        assert!(asked.borrow()[0].contains("to Anthropic"), "{:?}", asked.borrow());
        assert!(!path.exists());

        // Enter: the frame and the request go out, and the yes is kept.
        let (url, brain) = stub_brain(anthropic_brain());
        let (hooks, _) = real_hooks(&path, &[Some("\n")]);
        let mut out = Vec::new();
        run_with_output("test", &args(&url), fakes::backends(None).0, hooks, |l| out.push(l)).unwrap();
        let got = brain.join().unwrap();
        assert!(got.frames >= 1, "{out:?}");
        assert!(out.contains(&"consent: accepted for Anthropic".to_string()), "{out:?}");

        // The same recipients on the next run: no question.
        let (url, brain) = stub_brain(anthropic_brain());
        let (hooks, asked) = real_hooks(&path, &[]);
        run_with_output("test", &args(&url), fakes::backends(None).0, hooks, |_| {}).unwrap();
        assert!(brain.join().unwrap().frames >= 1);
        assert!(asked.borrow().is_empty());

        // A hosted safety check adds OpenAI: ask again before any frame.
        let mut more = anthropic_brain();
        more["decider"] = "openai:gpt-6-luna".into();
        let (url, brain) = stub_brain(more);
        let (hooks, asked) = real_hooks(&path, &[Some("n\n")]);
        let err = run_with_output("test", &args(&url), fakes::backends(None).0, hooks, |_| {}).unwrap_err();
        assert_eq!(err, "no screen sent: you did not accept");
        assert_eq!(brain.join().unwrap().frames, 0);
        assert!(asked.borrow()[0].contains("OpenAI is new"), "{:?}", asked.borrow());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_yes_for_one_own_server_is_not_a_yes_for_the_next() {
        let path = consent_file("own-server");
        let run = |address: &str, screen_local: bool, answers: &[Option<&str>]| {
            let (url, brain) = stub_brain(serde_json::json!({
                "session": "s_1", "brain": "freefall/0.2", "provider": "openai-compatible:qwen3-vl",
                "decider": "local", "stt": "off", "voice_local": false, "screen_local": screen_local
            }));
            let a = parse_args(&s(&["--brain", &url, "--text", "hi", "--seconds", "5"])).unwrap();
            let (mut hooks, asked) = real_hooks(&path, answers);
            hooks.base_url = Some(("openai-compatible", address.into()));
            let done = run_with_output("test", &a, fakes::backends(None).0, hooks, |_| {});
            brain.join().unwrap();
            let asked = asked.borrow().clone();
            (done.is_ok(), asked)
        };
        let (ran, asked) = run("https://a.example/v1", false, &[Some("\n")]);
        assert!(ran && asked[0].contains("server at a.example"), "{asked:?}");
        assert_eq!(
            run("https://a.example/v1", false, &[]),
            (true, vec![]),
            "accepted before"
        );
        let (ran, asked) = run("https://b.example/v1", false, &[Some("n\n")]);
        assert!(!ran && asked[0].contains("at b.example is new"), "{asked:?}");
        // Nobody receives anything: nothing to ask.
        assert_eq!(run("http://localhost:8000/v1", true, &[]), (true, vec![]));
        // The brain says otherwise: it may read another address.
        assert_eq!(run("http://localhost:8000/v1", false, &[Some("n\n")]).1.len(), 1);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// What [`ping_brain`] saw.
    struct Pinged {
        frames: usize,
        pings: usize,
        pongs: usize,
        /// A ping went unanswered past the brain's timeout, and it closed.
        timed_out: bool,
    }

    /// How often [`ping_brain`] pings, and how long it waits for each pong.
    const PING_EVERY: Duration = Duration::from_millis(200);
    const PONG_WITHIN: Duration = Duration::from_secs(1);

    /// A brain that, like the Python brain's websockets keepalive (a ping
    /// every 20 s, closed when no pong comes within 20 s), pings every
    /// PING_EVERY once the session exists and closes the session with 1011
    /// when a pong takes longer than PONG_WITHIN. It answers like
    /// [`stub_brain`].
    fn ping_brain(created: serde_json::Value) -> (String, std::thread::JoinHandle<Pinged>) {
        use crate::protocol::{encode, ev};
        use tungstenite::Message;
        use tungstenite::protocol::CloseFrame;
        use tungstenite::protocol::frame::coding::CloseCode;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/v1/session", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut ws = tungstenite::accept(stream).unwrap();
            // Non-blocking, never a read timeout (see transport.rs on Windows).
            ws.get_mut().set_nonblocking(true).unwrap();
            let mut got = Pinged {
                frames: 0,
                pings: 0,
                pongs: 0,
                timed_out: false,
            };
            let mut live = false;
            let mut outstanding: Option<Instant> = None;
            let mut last_ping: Option<Instant> = None;
            let end = Instant::now() + Duration::from_secs(20);
            while Instant::now() < end {
                match ws.read() {
                    Ok(Message::Binary(_)) => got.frames += 1,
                    Ok(Message::Pong(_)) => {
                        got.pongs += 1;
                        outstanding = None;
                    }
                    Ok(Message::Text(text)) => {
                        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
                        let reply = match v["type"].as_str().unwrap_or_default() {
                            ev::SESSION_CREATE => {
                                live = true;
                                Some(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
                            }
                            ev::INPUT_TEXT_APPEND => {
                                let task = serde_json::json!({"task_id": 1, "state": "done", "title": "t"});
                                Some(encode(ev::TASK_UPDATED, Some("s_1"), 1.0, 2, &task))
                            }
                            _ => None,
                        };
                        if let Some(reply) = reply {
                            let _ = ws.send(Message::text(reply));
                        }
                    }
                    Ok(Message::Close(_)) => break,
                    Ok(_) => {}
                    Err(tungstenite::Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        // Nothing left to read right now: only here can a
                        // ping count as unanswered (a pong already waiting
                        // on the socket is read first, however slow this
                        // thread was scheduled).
                        if live && outstanding.is_some_and(|sent| sent.elapsed() > PONG_WITHIN) {
                            got.timed_out = true;
                            let _ = ws.close(Some(CloseFrame {
                                code: CloseCode::Error,
                                reason: "keepalive ping timeout".into(),
                            }));
                            let _ = ws.flush();
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
                if !live {
                    continue;
                }
                if outstanding.is_none() && last_ping.is_none_or(|t| t.elapsed() >= PING_EVERY) {
                    let _ = ws.send(Message::Ping(Vec::new().into()));
                    got.pings += 1;
                    outstanding = Some(Instant::now());
                    last_ping = outstanding;
                }
            }
            got
        });
        (url, handle)
    }

    #[test]
    fn pings_during_a_long_consent_question_keep_the_session_open() {
        // public #2555: on Windows and Linux the session dropped with a
        // keepalive timeout while the consent question waited on stdin
        // (about 40 s, the brain's 20 s ping plus 20 s timeout). Here the
        // user takes 4 s, four times the stub brain's 1 s timeout.
        let path = consent_file("keepalive");
        let (url, brain) = ping_brain(anthropic_brain());
        let a = parse_args(&s(&["--brain", &url, "--text", "hi", "--seconds", "5"])).unwrap();
        let gate = consent::Gate::new(
            Some(path.clone()),
            false,
            Box::new(|_q: &str, idle: &mut dyn FnMut()| {
                let until = Instant::now() + 4 * PONG_WITHIN;
                while Instant::now() < until {
                    idle();
                    std::thread::sleep(Duration::from_millis(5));
                }
                Some("\n".into())
            }),
        );
        let hooks = RunHooks {
            consent: Some(gate),
            ..RunHooks::fake()
        };
        let mut out = Vec::new();
        let result = run_with_output("freefall-windows/0.2", &a, fakes::backends(None).0, hooks, |l| {
            out.push(l)
        });
        let got = brain.join().unwrap();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
        assert_eq!(result, Ok(()), "{out:?}");
        assert!(!got.timed_out, "a ping went unanswered during the question: {out:?}");
        assert!(got.pings >= 5, "the brain pinged {} times", got.pings);
        assert!(
            got.pongs + 1 >= got.pings,
            "{} pongs for {} pings",
            got.pongs,
            got.pings
        );
        assert!(got.frames >= 1, "the run went on after the yes: {out:?}");
        assert!(out.contains(&"consent: accepted for Anthropic".to_string()), "{out:?}");
    }

    #[test]
    fn nothing_read_during_the_consent_question_is_acted_on_before_the_yes() {
        // The keepalive reads only hold what arrives: a command sent while
        // the question is open must not run (nor any element table go out)
        // when the user says no.
        use crate::protocol::{encode, ev};
        use crate::transport::{Incoming, mem_pair};
        use serde_json::json;

        let (transport, mut brain) = mem_pair();
        let (backends, h) = fakes::backends(Some(FAKE_TARGET));
        let mut cfg = ClientConfig::new("freefall-windows/0.2");
        cfg.mode = Mode::Background;
        cfg.scope = CaptureScope::Private {
            display: 1,
            binding: FAKE_TARGET,
            name: "Fixture".into(),
        };
        let mut c = Client::new(cfg, transport, backends);
        let created = json!({"session": "s_1", "brain": "test"});
        brain
            .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
            .unwrap();
        c.start(Duration::from_secs(1)).unwrap();
        let click = json!({"cmds": [{"cmd_id": "c_1", "line": "click 10 10", "mode": "background"}]});
        brain
            .send_text(encode(ev::COMMANDS, Some("s_1"), 0.0, 2, &click))
            .unwrap();
        brain
            .send_text(encode(ev::AX_QUERY, Some("s_1"), 0.0, 3, &json!({"query_id": "q_1"})))
            .unwrap();
        let path = consent_file("held");
        let mut gate = consent::Gate::new(
            Some(path.clone()),
            false,
            Box::new(|_q: &str, idle: &mut dyn FnMut()| {
                for _ in 0..5 {
                    idle();
                }
                Some("n\n".into())
            }),
        );
        let err = gate
            .check(&[], &mut |_| {}, &mut || c.keep_alive(Duration::from_millis(20)))
            .unwrap_err();
        assert_eq!(err, "no screen sent: you did not accept");
        assert!(h.posted.borrow().is_empty(), "no input was posted");
        assert!(h.ax_reads.borrow().is_empty(), "no element table was read");
        assert_eq!(*h.grabs.borrow(), 0);
        let sent: Vec<_> = std::iter::from_fn(|| brain.recv(Duration::from_millis(20)).ok().flatten())
            .filter(|m| !matches!(m, Incoming::Closed))
            .take(10)
            .collect();
        assert_eq!(sent.len(), 1, "only session.create went out: {sent:?}");
        // What was held is handed to the session loop in order, after a yes.
        assert!(matches!(c.pump(Duration::ZERO), Ok(Some(BrainEvent::Commands(_)))));
        assert!(matches!(c.pump(Duration::ZERO), Ok(Some(BrainEvent::AxQuery(_)))));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_missing_model_key_is_named_before_the_consent_question_and_the_run_goes_on() {
        // public #2555: with no key set, a run asked for consent and captured
        // the screen, and only then said the key was missing. The fix line
        // now comes first; the run goes on, since instant commands need no
        // key (found in review: an early exit broke them).
        for (client, fix) in [
            (
                "freefall-windows/0.2",
                "Missing model key. Set FREEFALL_TEST_UNSET_KEY in your user environment variables",
            ),
            (
                "freefall-linux/0.2",
                "Missing model key. Run export FREEFALL_TEST_UNSET_KEY=<your key>",
            ),
        ] {
            let mut created = anthropic_brain();
            created["missing_key_env"] = "FREEFALL_TEST_UNSET_KEY".into();
            let (url, brain) = stub_brain(created);
            let a = parse_args(&s(&["--brain", &url, "--text", "hi", "--seconds", "5"])).unwrap();
            let path = consent_file("missing-key");
            // One log for what is printed and when the question is asked.
            let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
            let asked = seen.clone();
            let gate = consent::Gate::new(
                Some(path.clone()),
                false,
                Box::new(move |_q: &str, _idle: &mut dyn FnMut()| {
                    asked.borrow_mut().push("QUESTION".into());
                    Some("\n".into())
                }),
            );
            let hooks = RunHooks {
                consent: Some(gate),
                ..RunHooks::fake()
            };
            let (backends, h) = fakes::backends(None);
            let printed = seen.clone();
            run_with_output(client, &a, backends, hooks, |l| printed.borrow_mut().push(l)).unwrap();
            let got = brain.join().unwrap();
            let seen = seen.borrow();
            let at = |want: &str| seen.iter().position(|l| l.starts_with(want));
            let fixed = at(fix).unwrap_or_else(|| panic!("{client}: no key fix in {seen:?}"));
            assert!(
                fixed < at("QUESTION").unwrap(),
                "{client}: before the question: {seen:?}"
            );
            assert_eq!(seen.iter().filter(|l| l.starts_with("Missing model key")).count(), 1);
            // The run went on: the frame and the request reached the brain.
            assert!(*h.grabs.borrow() >= 1 && got.frames >= 1, "{client}");
            assert!(got.kinds.iter().any(|k| k == crate::protocol::ev::INPUT_TEXT_APPEND));
            let _ = std::fs::remove_dir_all(path.parent().unwrap());
        }
        // A reported name that is not a plain variable name is never printed.
        assert!(!missing_key_fix("A B; rm", Some("linux"), true).contains("rm"));
        assert!(missing_key_fix("", Some("windows"), false).contains("the model API key"));
    }

    #[test]
    fn a_key_this_terminal_has_but_the_brain_lacks_says_to_restart_the_brain() {
        // User video (triage 13b): a brain started before the key was set
        // kept saying "Set <key>", and setting it again changed nothing.
        let windows = missing_key_fix("OPENROUTER_API_KEY", Some("windows"), true);
        assert!(windows.starts_with("Missing model key. This terminal has OPENROUTER_API_KEY, but the brain does not"));
        assert!(windows.contains("Close the \"Freefall brain\" window"), "{windows}");
        assert!(
            !windows.contains("Set OPENROUTER_API_KEY"),
            "never asks to set it again: {windows}"
        );
        let linux = missing_key_fix("OPENROUTER_API_KEY", Some("linux"), true);
        assert!(
            linux.contains("start it again from this terminal") && !linux.contains("export"),
            "{linux}"
        );
        // A name that is not plain stays generic, whatever this shell has.
        assert!(missing_key_fix("A B", Some("windows"), true).starts_with("Missing model key. Set the model API key"));
        // From a real run: PATH is set in every test process, so a brain that
        // reports it missing is one this shell has it for.
        let mut created = anthropic_brain();
        created["missing_key_env"] = "PATH".into();
        let (url, brain) = stub_brain(created);
        let a = parse_args(&s(&["--brain", &url, "--text", "hi", "--seconds", "5"])).unwrap();
        let mut seen = Vec::new();
        let (backends, _h) = fakes::backends(None);
        run_with_output("freefall-windows/0.2", &a, backends, RunHooks::fake(), |l| seen.push(l)).unwrap();
        brain.join().unwrap();
        let fixes: Vec<_> = seen.iter().filter(|l| l.starts_with("Missing model key")).collect();
        assert_eq!(fixes.len(), 1, "{seen:?}");
        assert!(
            fixes[0].contains("This terminal has PATH, but the brain does not"),
            "{seen:?}"
        );
    }

    #[test]
    fn a_dry_run_result_says_nothing_reached_the_app() {
        // public #3003, #2809: a bare "ok=true" read as typed.
        use crate::protocol::CommandResult;
        let result = |ok: bool, via: Option<&str>, error: Option<&str>| CommandResult {
            cmd_id: "c_1".into(),
            ok,
            at: 1.0,
            error: error.map(String::from),
            observed: via.map(|v| serde_json::json!({"via": v, "planned": ["unicode 11 chars"]})),
        };
        assert_eq!(
            result_line(&result(true, Some("dry-run"), None)),
            format!("c_1 ok=true planned: unicode 11 chars. {DRY_RUN_NOTE}")
        );
        assert!(DRY_RUN_NOTE.starts_with("dry run: nothing was typed"));
        // Posted input, a no-op line and a refusal keep their lines.
        assert_eq!(result_line(&result(true, Some("hid-events"), None)), "c_1 ok=true ");
        assert_eq!(result_line(&result(true, Some("noop"), None)), "c_1 ok=true ");
        assert_eq!(
            result_line(&result(false, None, Some("no_frame_mapping"))),
            "c_1 ok=false no_frame_mapping"
        );
    }

    #[test]
    fn a_dry_run_shows_its_steps_but_never_what_would_be_typed() {
        let steps = |planned: &[&str]| planned_steps(&serde_json::json!({ "planned": planned }));
        assert_eq!(
            steps(&["mouse_move 10.0 20.0", "mouse_down left", "mouse_up left"]),
            "mouse_move 10.0 20.0, mouse_down left, mouse_up left"
        );
        // A shortcut is named; a letter pressed alone, or with shift, is text.
        let copy = ["key_down control", "key_down c", "key_up c", "key_up control"];
        assert_eq!(steps(&copy), copy.join(", "));
        for typed in [
            &["key_down s", "key_up s"][..],
            &["key_down shift", "key_down s", "key_up s", "key_up shift"],
            &["key_down enter", "key_up enter", "key_down s"],
        ] {
            let line = steps(typed);
            assert!(!line.contains("key_down s,") && !line.ends_with(" s"), "{line}");
            assert!(line.contains("key_down (a character)"), "{line}");
        }
        assert_eq!(steps(&[]), "");
        let long = steps(&["sleep 1"; 15]);
        assert!(long.ends_with("sleep 1 and 3 more"), "{long}");
    }

    #[test]
    fn a_forgotten_value_is_refused_before_anything_runs() {
        let parse = |args: &[&str]| parse_args(&s(args));
        for (args, flag) in [
            (&["--text", "--fake"][..], "--text"),
            (&["--private", "--max-width", "960"], "--private"),
            (&["--private", "  "], "--private"),
            (&["--brain", ""], "--brain"),
            (&["--voice-file", "--yes"], "--voice-file"),
            (&["--mode", "--text", "hi"], "--mode"),
        ] {
            assert_eq!(parse(args).unwrap_err(), format!("{flag} needs a value"), "{args:?}");
        }
        assert_eq!(parse(&["--text", " "]).unwrap_err(), "--text needs a non-empty request");
        // Only this client's own flags: a request may start with dashes.
        for text in ["--example", "explain --fake"] {
            assert_eq!(parse(&["--text", text]).unwrap().text.as_deref(), Some(text));
        }
        let name = |n: usize| "n".repeat(n);
        assert!(parse(&["--private", &name(256)]).is_ok());
        assert!(
            parse(&["--private", &name(257)])
                .unwrap_err()
                .contains("at most 256 characters")
        );
    }

    #[test]
    fn the_brains_model_flags_are_explained_without_repeating_their_value() {
        for args in [
            &["--provider", "sk-not-a-model"][..],
            &["--provider=sk-not-a-model"],
            &["--model", "sk-not-a-model"],
            &["--model=sk-not-a-model"],
        ] {
            let err = parse_args(&s(args)).unwrap_err();
            assert!(
                err.contains("--provider PROVIDER:MODEL") && err.contains("--brain URL"),
                "{err}"
            );
            assert!(!err.contains("sk-not-a-model"), "{err}");
        }
        assert!(parse_args(&s(&["--models"])).unwrap_err().contains("unknown argument"));
    }

    #[test]
    fn the_version_is_the_whole_one() {
        assert_eq!(parse_args(&s(&["--version"])).unwrap_err(), VERSION_FLAG);
        assert_eq!(
            version_line("freefall-linux/0.4"),
            format!("freefall-linux {}", env!("CARGO_PKG_VERSION"))
        );
        assert!(USAGE.contains(VERSION_FLAG));
    }

    #[cfg(unix)]
    #[test]
    fn an_argument_that_is_no_text_is_an_error_not_a_panic() {
        use std::os::unix::ffi::OsStringExt;
        let bad = std::ffi::OsString::from_vec(vec![b'a', 0xff]);
        let err = unicode_args(["--text".into(), bad].into_iter()).unwrap_err();
        assert_eq!(err, "error: command-line arguments must be valid Unicode");
        assert_eq!(unicode_args(["--fake".into()].into_iter()), Ok(s(&["--fake"])));
    }

    #[test]
    fn a_run_out_of_time_names_the_limit() {
        let line = timed_out(30, true);
        assert!(line.starts_with(TASK_TIMEOUT), "{line}");
        assert!(line.contains("30 s") && line.contains("--seconds"), "{line}");
        let app = timed_out(180, false);
        assert!(app.contains("180 s") && !app.contains("--seconds"), "{app}");
    }

    #[test]
    fn a_typed_line_that_was_not_read_back_says_so() {
        // public #3454: "ok=true" read as typed when nothing showed the text arrived.
        use crate::protocol::CommandResult;
        let result = |observed: serde_json::Value| CommandResult {
            cmd_id: "c_1".into(),
            ok: true,
            at: 1.0,
            error: None,
            observed: Some(observed),
        };
        let unread = serde_json::json!({"via": "pid-events", "verified": false, "unverified": "read_failed"});
        assert_eq!(
            result_line(&result(unread)),
            format!("c_1 ok=true {UNVERIFIED_NOTE} (read_failed)")
        );
        let verified = serde_json::json!({"via": "pid-events", "verified": true});
        assert_eq!(result_line(&result(verified)), "c_1 ok=true ");
    }

    #[test]
    fn yes_is_a_flag() {
        assert!(parse_args(&s(&["--yes"])).unwrap().yes);
        assert!(!parse_args(&s(&[])).unwrap().yes);
    }

    #[test]
    fn a_refused_request_ends_at_once_with_the_brains_words() {
        use crate::protocol::{encode, ev};
        use crate::transport::mem_pair;
        use serde_json::json;

        let cases = [
            (
                "freefall-windows/0.2",
                "missing_key",
                "No key for OpenRouter. Run setx OPENROUTER_API_KEY <your key> in a terminal, then start Freefall again.",
            ),
            (
                "freefall-linux/0.2",
                "missing_key",
                "No key for OpenRouter. Run export OPENROUTER_API_KEY=<your key>, then start Freefall from that terminal.",
            ),
            (
                "freefall-linux/0.2",
                "dry_run_only",
                "The demo model only runs in dry run.",
            ),
            (
                "freefall-windows/0.2",
                "bad_config",
                "provider spec 'gemini' needs a model, e.g. gemini:<model>",
            ),
        ];
        for (client, code, message) in cases {
            let (transport, mut brain) = mem_pair();
            let mut c = Client::new(ClientConfig::new(client), transport, fakes::backends(None).0);
            let created = json!({"session": "s_1", "brain": "test"});
            brain
                .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
                .unwrap();
            c.start(Duration::from_secs(1)).unwrap();
            let error = json!({"code": code, "message": message});
            brain.send_text(encode(ev::ERROR, Some("s_1"), 1.0, 2, &error)).unwrap();
            // The clock stands still for a few reads: without the fix the
            // loop waits out the whole budget and says "timed out".
            let budget = Duration::from_secs(30);
            let mut clock = [0, 0, 0, 0].into_iter().map(Duration::from_secs);
            let outcome = wait_for_task(&mut c, budget, || clock.next().unwrap_or(budget), &mut |_| {}, false);
            assert_eq!(outcome, Err(message.to_string()), "{client} {code}");
        }
    }

    #[test]
    fn a_task_list_runs_to_its_last_task() {
        use crate::protocol::{encode, ev};
        use crate::transport::mem_pair;
        use serde_json::json;

        // (task id, state, origin) in the order the brain publishes them.
        type Update = (u64, &'static str, &'static str);
        let run = |updates: &[Update], times: &[u64]| {
            let (transport, mut brain) = mem_pair();
            let (backends, _) = fakes::backends(None);
            let mut c = Client::new(ClientConfig::new("test"), transport, backends);
            let created = json!({"session": "s_1", "brain": "test"});
            brain
                .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
                .unwrap();
            c.start(Duration::from_secs(1)).unwrap();
            for (i, (id, state, origin)) in updates.iter().enumerate() {
                let task = json!({"task_id": id, "state": state, "title": format!("t{id}"), "origin": origin});
                brain
                    .send_text(encode(ev::TASK_UPDATED, Some("s_1"), 1.0, i as u64 + 2, &task))
                    .unwrap();
            }
            let budget = Duration::from_secs(10);
            let mut clock = times.iter().copied().map(Duration::from_secs);
            let mut lines = Vec::new();
            let end = wait_for_task(
                &mut c,
                budget,
                || clock.next().unwrap_or(Duration::from_secs(99)),
                &mut |l| lines.push(l),
                false,
            );
            (end, lines)
        };
        let listed = [(1, "active", "user"), (2, "queued", "user"), (1, "done", "user")];
        let with = |more: &[Update]| [&listed[..], more].concat();
        let still = [0; 40];

        let (end, lines) = run(&with(&[(2, "active", "user"), (2, "done", "user")]), &still);
        assert_eq!((end, lines), (Ok(()), vec!["task: t1".into(), "task: t2".into()]));
        // The first one done is not the end of the run.
        assert_eq!(run(&listed, &still).0, Err(TASK_TIMEOUT.into()));
        // One that failed or never started: the run did not do what was asked.
        assert_eq!(
            run(&with(&[(2, "stopped", "user")]), &still).0,
            Err("task stopped".into())
        );
        // A task the model added stays queued for good: not waited for.
        let added = [(1, "active", "user"), (2, "queued", "model"), (1, "done", "user")];
        assert_eq!(run(&added, &still).0, Ok(()));
        // The second task has its own ten seconds: 8 + 8 is not a timeout.
        let slow = [0, 0, 0, 0, 0, 0, 0, 0, 0, 8, 8, 8, 8, 8, 16, 16, 16, 16, 16, 16];
        assert_eq!(
            run(&with(&[(2, "active", "user"), (2, "done", "user")]), &slow).0,
            Ok(())
        );
    }

    #[test]
    fn an_all_checked_list_ends_at_once_and_other_errors_still_wait() {
        // public #3591: every item of the checklist was already checked, so no
        // task will ever start. The brain says so with `nothing_to_do`; a
        // generic `bad_event` still waits for the task as before.
        use crate::protocol::{encode, ev};
        use crate::transport::mem_pair;
        use serde_json::json;

        let all_checked = "nothing to do: every task in the list is already checked off";
        let cases = [
            ("nothing_to_do", all_checked, Err(all_checked.to_string())),
            (
                "bad_event",
                "Invalid event or busy session",
                Err(TASK_TIMEOUT.to_string()),
            ),
        ];
        for (code, message, expected) in cases {
            let (transport, mut brain) = mem_pair();
            let mut c = Client::new(
                ClientConfig::new("freefall-windows/0.2"),
                transport,
                fakes::backends(None).0,
            );
            let created = json!({"session": "s_1", "brain": "test"});
            brain
                .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
                .unwrap();
            c.start(Duration::from_secs(1)).unwrap();
            let error = json!({"code": code, "message": message});
            brain.send_text(encode(ev::ERROR, Some("s_1"), 1.0, 2, &error)).unwrap();
            let budget = Duration::from_secs(30);
            let mut clock = [0, 0, 0, 0].into_iter().map(Duration::from_secs);
            let outcome = wait_for_task(&mut c, budget, || clock.next().unwrap_or(budget), &mut |_| {}, false);
            assert_eq!(outcome, expected, "{code}");
        }
    }

    #[test]
    fn refresh_only_while_the_task_is_pending() {
        use crate::protocol::{encode, ev};
        use crate::transport::mem_pair;
        use serde_json::json;

        let check = |states: &[&str], seconds, expected, frames| {
            let (transport, mut brain) = mem_pair();
            let (backends, h) = fakes::backends(Some(FAKE_TARGET));
            let mut cfg = ClientConfig::new("test");
            cfg.scope = CaptureScope::Private {
                display: 1,
                binding: FAKE_TARGET,
                name: "Fixture".into(),
            };
            let mut c = Client::new(cfg, transport, backends);
            let created = json!({"session": "s_1", "brain": "test"});
            brain
                .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
                .unwrap();
            c.start(Duration::from_secs(1)).unwrap();
            c.capture_once().unwrap();
            for (i, state) in states.iter().enumerate() {
                let task = json!({"task_id": 1, "state": state, "title": "test"});
                brain
                    .send_text(encode(ev::TASK_UPDATED, Some("s_1"), 1.0, i as u64 + 2, &task))
                    .unwrap();
            }
            // The first read reaches the one-second refresh boundary.
            let budget = Duration::from_secs(seconds);
            let mut clock = [0, 1, 1, 1].into_iter().map(Duration::from_secs);
            let outcome = wait_for_task(&mut c, budget, || clock.next().unwrap_or(budget), &mut |_| {}, false);
            assert_eq!(outcome, expected);
            assert_eq!(*h.grabs.borrow(), frames);
            assert_eq!(h.ax_reads.borrow().len(), frames as usize);
        };
        check(&["done"], u64::MAX, Ok(()), 1);
        check(&["stopped"], 2, Err("task stopped".into()), 1);
        check(&["active"], 1, Err(TASK_TIMEOUT.into()), 1);
        check(&["active", "done"], 2, Ok(()), 2);
    }

    #[test]
    fn only_the_requests_own_task_ends_the_run() {
        use crate::protocol::{encode, ev};
        use crate::transport::mem_pair;
        use serde_json::{Value, json};

        // Each event: (task_id, state, origin). A model task ("task add ...")
        // can go done while the user's request still runs.
        let run = |events: &[Value], error: Option<(&str, &str)>| {
            let (transport, mut brain) = mem_pair();
            let mut c = Client::new(ClientConfig::new("test"), transport, fakes::backends(None).0);
            let created = json!({"session": "s_1", "brain": "test"});
            brain
                .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
                .unwrap();
            c.start(Duration::from_secs(1)).unwrap();
            let mut seq = 2;
            for task in events {
                brain
                    .send_text(encode(ev::TASK_UPDATED, Some("s_1"), 1.0, seq, task))
                    .unwrap();
                seq += 1;
            }
            if let Some((code, message)) = error {
                let e = json!({"code": code, "message": message});
                brain.send_text(encode(ev::ERROR, Some("s_1"), 1.0, seq, &e)).unwrap();
            }
            // The clock stands still for more reads than there are events,
            // then the budget runs out.
            let budget = Duration::from_secs(30);
            let mut clock = std::iter::repeat_n(Duration::ZERO, 2 * events.len() + 4);
            wait_for_task(&mut c, budget, || clock.next().unwrap_or(budget), &mut |_| {}, false)
        };
        let user = |id: u64, state: &str| json!({"task_id": id, "state": state, "title": "t", "origin": "user"});
        let model = |id: u64, state: &str| json!({"task_id": id, "state": state, "title": "m", "origin": "model"});
        let bare = |id: u64, state: &str| json!({"task_id": id, "state": state, "title": "t"});

        // Another task's done does not end the request.
        let other_done = [user(1, "active"), model(2, "active"), model(2, "done")];
        assert_eq!(run(&other_done, None), Err(TASK_TIMEOUT.into()));
        // Nor does a model task announced before the request's own task.
        assert_eq!(
            run(&[model(2, "done"), user(1, "active")], None),
            Err(TASK_TIMEOUT.into())
        );
        // Nor another task's stop.
        assert_eq!(
            run(&[user(1, "active"), model(2, "stopped")], None),
            Err(TASK_TIMEOUT.into())
        );
        // The request's own done does.
        let own_done = [user(1, "active"), model(2, "done"), user(1, "done")];
        assert_eq!(run(&own_done, None), Ok(()));
        assert_eq!(run(&[model(2, "done"), user(1, "done")], None), Ok(()));
        // A stop (cancel) of the request's own task still ends it.
        let own_stopped = [user(1, "active"), model(2, "done"), user(1, "stopped")];
        assert_eq!(run(&own_stopped, None), Err("task stopped".into()));
        // So does an error that refuses the request.
        let refused = Some(("missing_key", "No key for OpenRouter."));
        assert_eq!(
            run(&[user(1, "active"), model(2, "done")], refused),
            Err("No key for OpenRouter.".into())
        );
        // A later user task (another request's) is not the run's task either.
        assert_eq!(
            run(&[user(1, "active"), user(3, "done")], None),
            Err(TASK_TIMEOUT.into())
        );
        // A brain that sends no origin: the first task announced, as before.
        assert_eq!(run(&[bare(1, "active"), bare(1, "done")], None), Ok(()));
        assert_eq!(
            run(&[bare(1, "active"), bare(2, "done")], None),
            Err(TASK_TIMEOUT.into())
        );
    }

    // A transport on the runner's clock. A read advances to the next event
    // or its timeout, so a second of idle time needs no wall-clock sleep.
    fn frame_times(mode: Mode, batches: &[(u64, &[&str])], done: u64) -> Vec<u128> {
        use crate::privacy::AxNode;
        use crate::protocol::{encode, ev};
        use crate::transport::Incoming;
        use serde_json::json;
        use std::cell::Cell;
        use std::collections::VecDeque;

        struct Script<'a> {
            now: &'a Cell<Duration>,
            events: VecDeque<(Duration, String)>,
            frames: &'a mut Vec<u128>,
        }
        impl Transport for Script<'_> {
            fn send_text(&mut self, _: String) -> Result<(), String> {
                Ok(())
            }
            fn send_binary(&mut self, _: Vec<u8>) -> Result<(), String> {
                self.frames.push(self.now.get().as_millis());
                Ok(())
            }
            fn recv(&mut self, timeout: Duration) -> Result<Option<Incoming>, String> {
                let until = self.now.get() + timeout;
                if self.events.front().is_some_and(|(at, _)| *at <= until) {
                    let (at, event) = self.events.pop_front().unwrap();
                    self.now.set(at);
                    return Ok(Some(Incoming::Text(event)));
                }
                self.now.set(until);
                Ok(None)
            }
        }

        let now = Cell::new(Duration::ZERO);
        let mut frames = Vec::new();
        let mut events = VecDeque::new();
        let mut queue = |ms, kind, data| {
            let event = encode(kind, Some("s_1"), 0.0, events.len() as u64 + 1, &data);
            events.push_back((Duration::from_millis(ms), event));
        };
        queue(0, ev::SESSION_CREATED, json!({"session":"s_1","brain":"test"}));
        for (ms, lines) in batches {
            let cmds: Vec<_> = lines
                .iter()
                .enumerate()
                .map(|(i, line)| {
                    let mut cmd = json!({"cmd_id":format!("c_{ms}_{i}"), "line":line, "frame_seq":1});
                    if *line == "press #1" {
                        cmd["element"] = json!({"table":"t1", "n":1});
                    }
                    cmd
                })
                .collect();
            queue(*ms, ev::COMMANDS, json!({"cmds":cmds}));
        }
        queue(
            done,
            ev::TASK_UPDATED,
            json!({"task_id":1, "state":"done", "title":"test"}),
        );
        let (backends, h) = fakes::backends(Some(FAKE_TARGET));
        h.tree.borrow_mut().push(AxNode {
            role: "button".into(),
            title: Some("Test".into()),
            owner: Some(FAKE_TARGET),
            rect: [30, 30, 100, 50],
            enabled: true,
            ..Default::default()
        });
        let mut cfg = ClientConfig::new("test");
        cfg.mode = mode;
        cfg.scope = CaptureScope::Private {
            display: 1,
            binding: FAKE_TARGET,
            name: "Fixture".into(),
        };
        let t = Script {
            now: &now,
            events,
            frames: &mut frames,
        };
        let mut c = Client::new(cfg, t, backends);
        c.start(Duration::from_secs(1)).unwrap();
        c.capture_once().unwrap();
        wait_for_task(&mut c, Duration::from_secs(2), || now.get(), &mut |_| {}, false).unwrap();
        drop(c);
        frames
    }

    // public #3401: a Private-mode target minimized (or moved to another
    // desktop) at `away_ms`. Returns when each frame and the hold went out,
    // in ms on the runner's clock. With `watch`, the X11 unmap reaches the
    // run loop through `RunHooks::window_changed` (stubbed here).
    fn hold_times(away_ms: Option<u64>, watch: bool, spurious_ms: Option<u64>) -> (Vec<u128>, Vec<u128>) {
        use crate::protocol::{encode, ev};
        use crate::transport::Incoming;
        use serde_json::json;
        use std::cell::{Cell, RefCell};
        use std::rc::Rc;

        struct Script {
            now: Rc<Cell<Duration>>,
            created: Option<String>,
            away: Option<Duration>,
            windows: Rc<RefCell<Vec<WindowInfo>>>,
            unmapped: Rc<Cell<bool>>,
            frames: Rc<RefCell<Vec<u128>>>,
            holds: Rc<RefCell<Vec<u128>>>,
        }
        impl Transport for Script {
            fn send_text(&mut self, text: String) -> Result<(), String> {
                if text.contains("\"frames_held\":\"") {
                    self.holds.borrow_mut().push(self.now.get().as_millis());
                }
                Ok(())
            }
            fn send_binary(&mut self, _: Vec<u8>) -> Result<(), String> {
                self.frames.borrow_mut().push(self.now.get().as_millis());
                Ok(())
            }
            fn recv(&mut self, timeout: Duration) -> Result<Option<Incoming>, String> {
                if let Some(created) = self.created.take() {
                    return Ok(Some(Incoming::Text(created)));
                }
                let until = self.now.get() + timeout;
                // The window manager unmaps the frame: the window list says
                // so from now on, and the X server queues an UnmapNotify.
                if let Some(at) = self.away.filter(|at| *at <= until) {
                    self.away = None;
                    self.now.set(at);
                    self.windows.borrow_mut().clear();
                    self.unmapped.set(true);
                    return Ok(None);
                }
                self.now.set(until);
                Ok(None)
            }
        }

        let (backends, h) = fakes::backends(Some(FAKE_TARGET));
        let now = Rc::new(Cell::new(Duration::ZERO));
        let unmapped = Rc::new(Cell::new(false));
        let frames = Rc::new(RefCell::new(Vec::new()));
        let holds = Rc::new(RefCell::new(Vec::new()));
        let t = Script {
            now: now.clone(),
            created: Some(encode(
                ev::SESSION_CREATED,
                Some("s_1"),
                0.0,
                1,
                &json!({"session":"s_1","brain":"test"}),
            )),
            away: away_ms.map(Duration::from_millis),
            windows: h.windows.clone(),
            unmapped: unmapped.clone(),
            frames: frames.clone(),
            holds: holds.clone(),
        };
        let mut cfg = ClientConfig::new("test");
        cfg.scope = CaptureScope::Private {
            display: 1,
            binding: FAKE_TARGET,
            name: "Fixture".into(),
        };
        let mut c = Client::new(cfg, t, backends);
        c.start(Duration::from_secs(1)).unwrap();
        c.capture_once().unwrap();
        let clock = now.clone();
        let mut spurious = spurious_ms.map(Duration::from_millis);
        let mut window_changed = move || {
            if spurious.is_some_and(|at| clock.get() >= at) {
                spurious = None;
                return true; // a map event while the window stays visible
            }
            unmapped.replace(false)
        };
        let budget = Duration::from_millis(1600);
        let outcome = if watch {
            wait_for_task_watching(&mut c, budget, || now.get(), &mut window_changed, &mut |_| {}, false)
        } else {
            wait_for_task(&mut c, budget, || now.get(), &mut |_| {}, false)
        };
        assert_eq!(outcome, Err(TASK_TIMEOUT.into()));
        drop(c);
        (frames.take(), holds.take())
    }

    #[test]
    fn a_minimized_target_is_held_at_the_unmap_not_at_the_next_regular_check() {
        // Without the watch the hold waits for the one-second check: for that
        // long observe returned the old picture as current (public #3401).
        assert_eq!(hold_times(Some(300), false, None), (vec![0], vec![1000]));
        // The unmap the X server reports at once captures right away.
        let (frames, holds) = hold_times(Some(300), true, None);
        assert_eq!(frames, [0]);
        assert_eq!(holds.len(), 1, "{holds:?}");
        assert!(holds[0] <= 400, "held at {} ms, not at the unmap (300 ms)", holds[0]);
    }

    #[test]
    fn a_still_visible_target_keeps_its_regular_frames_with_the_watch() {
        // Nothing changes on screen: the same frames as without the watch,
        // and never a hold for a window that is only still.
        assert_eq!(hold_times(None, true, None), hold_times(None, false, None));
        assert_eq!(hold_times(None, true, None), (vec![0, 1000], vec![]));
        // A map event on a visible window captures it, one repaint after the
        // last frame at the earliest, keeps the regular check and holds nothing.
        let (frames, holds) = hold_times(None, true, Some(100));
        assert_eq!(frames, [0, 250, 1000]);
        assert!(holds.is_empty(), "{holds:?}");
    }

    #[test]
    fn background_refresh_follows_the_last_action_and_keeps_the_regular_check() {
        let run = |batches: &[(u64, &[&str])]| frame_times(Mode::Background, batches, 1150);
        assert_eq!(run(&[(50, &["click 44 44", "done", "invalid"])]), [0, 300, 1000]);
        assert_eq!(run(&[(50, &["press #1"])]), [0, 300, 1000]);
        assert_eq!(run(&[(0, &["press tab"]), (50, &["press #1"])]), [0, 550, 1000]);
        assert_eq!(run(&[(50, &["press #1", "press tab"])]), [0, 550, 1000]);
        assert_eq!(run(&[(850, &["press tab"])]), [0, 1100]);
        // A sustained burst cannot starve the regular check. Its last post
        // still gets a chance to repaint if that check fires a millisecond later.
        let burst: &[(u64, &[&str])] = &[(990, &["press x"]), (1190, &["press y"]), (1249, &["press z"])];
        assert_eq!(frame_times(Mode::Background, burst, 1800), [0, 1250, 1749]);
    }

    #[test]
    fn no_extra_frame_for_finished_refused_or_simulated_actions() {
        let click = &[(0, &["click 44 44"][..])];
        assert_eq!(frame_times(Mode::Background, click, 250), [0]);
        for mode in [Mode::DryRun, Mode::Guide] {
            assert_eq!(frame_times(mode, click, 1100), [0, 1000]);
        }
        let lines = &[
            "invalid",
            "click -1 -1",
            "move 5 5",
            "scroll 5 5 0 0",
            "release all",
            "wait 5",
            "done",
        ];
        assert_eq!(frame_times(Mode::Background, &[(0, lines)], 1100), [0, 1000]);
    }

    #[test]
    fn linux_and_windows_start_private_mode_on_the_apps_display() {
        let platform = |name: &str| ClientConfig::new(name).platform;
        assert!(picks_private_display(platform("freefall-linux/0.2.0").as_deref()));
        assert!(picks_private_display(platform("freefall-windows/0.2.0").as_deref()));
        assert!(!picks_private_display(platform("freefall-macos/0.2.0").as_deref()));
        assert!(!picks_private_display(None));
    }

    #[test]
    fn linux_private_mode_starts_on_display_one_while_no_window_is_painted() {
        let app = TargetBinding {
            pid: 4242,
            start_time: 7,
        };
        let display = |id, x| DisplayInfo {
            id,
            width_pt: 1280.0,
            height_pt: 800.0,
            scale: 1.0,
            origin: [x, 0.0],
        };
        let displays = [display(1, 0.0), display(2, 1280.0)];
        let on_second = [1400.0, 50.0, 400.0, 300.0];
        // X11 at startup: the window is tracked but not painted yet.
        let unpainted = [WindowInfo {
            owner: app,
            rect: on_second,
            on_screen: false,
        }];
        assert_eq!(
            startup_private_display(Some("linux"), app, &displays, &unpainted),
            Some(1)
        );
        assert_eq!(startup_private_display(Some("linux"), app, &displays, &[]), Some(1));
        // Windows still refuses a target with no visible window.
        assert_eq!(
            startup_private_display(Some("windows"), app, &displays, &unpainted),
            None
        );
        // A window that is on screen picks its display, as before.
        let painted = [WindowInfo {
            owner: app,
            rect: on_second,
            on_screen: true,
        }];
        assert_eq!(
            startup_private_display(Some("linux"), app, &displays, &painted),
            Some(2)
        );
        assert_eq!(
            startup_private_display(Some("windows"), app, &displays, &painted),
            Some(2)
        );
    }

    #[test]
    fn a_repeated_text_or_private_is_refused_not_dropped() {
        // public #3258: only the last --text was kept, the first silently lost.
        let err = parse_args(&s(&["--text", "Open Notepad", "--text", "Type hello"])).unwrap_err();
        assert_eq!(err, REPEATED_TEXT);
        assert!(err.contains("numbered list"));
        // Refused even when a later flag is wrong or the value is missing.
        assert_eq!(parse_args(&s(&["--text", "a", "--text"])).unwrap_err(), REPEATED_TEXT);
        let err = parse_args(&s(&[
            "--private",
            "notepad",
            "--mode",
            "background",
            "--private",
            "calc",
        ]))
        .unwrap_err();
        assert!(err.contains("--private was given more than once"), "{err}");
        // Once each is still fine.
        let a = parse_args(&s(&["--text", "Open Notepad", "--private", "notepad"])).unwrap();
        assert_eq!(
            (a.text.as_deref(), a.private.as_deref()),
            (Some("Open Notepad"), Some("notepad"))
        );
    }

    /// A Background run on an app: the brain sends `cmds`, they run, `after`
    /// happens to the app, and then the brain sends `later` (kind, data).
    fn end_of_task(
        cmds: &[&str],
        later: &[(&str, serde_json::Value)],
        after: fn(&fakes::FakeHandles),
    ) -> (Result<(), String>, Vec<String>) {
        use crate::protocol::{encode, ev};
        use crate::transport::mem_pair;
        use serde_json::json;

        let (transport, mut brain) = mem_pair();
        let (backends, h) = fakes::backends(Some(FAKE_TARGET));
        let mut cfg = ClientConfig::new("test");
        cfg.mode = Mode::Background;
        cfg.scope = CaptureScope::Private {
            display: 1,
            binding: FAKE_TARGET,
            name: "Fixture".into(),
        };
        let mut c = Client::new(cfg, transport, backends);
        let mut id = 0;
        let mut send = |kind: &str, data: &serde_json::Value| {
            id += 1;
            brain.send_text(encode(kind, Some("s_1"), 1.0, id, data)).unwrap();
        };
        send(ev::SESSION_CREATED, &json!({"session": "s_1", "brain": "test"}));
        c.start(Duration::from_secs(1)).unwrap();
        c.capture_once().unwrap();
        for (i, line) in cmds.iter().enumerate() {
            let cmd = json!({"cmd_id": format!("c_{i}"), "line": line, "mode": "background", "frame_seq": 1});
            send(ev::COMMANDS, &json!({"cmds": [cmd]}));
            while c.results.len() <= i {
                c.pump(Duration::from_secs(2)).unwrap();
            }
        }
        assert!(c.results.iter().all(|r| r.ok), "{:?}", c.results);
        after(&h);
        c.capture_once().unwrap();
        for (kind, data) in later {
            send(kind, data);
        }
        // Five seconds pass between two looks at the clock.
        let mut now = Duration::ZERO;
        let budget = Duration::from_secs(200);
        let outcome = wait_for_task(
            &mut c,
            budget,
            || {
                now += Duration::from_secs(5);
                now
            },
            &mut |_| {},
            false,
        );
        (outcome, c.said.clone())
    }

    fn task(state: &str) -> (&'static str, serde_json::Value) {
        let data = serde_json::json!({"task_id": 1, "state": state, "title": "test"});
        (crate::protocol::ev::TASK_UPDATED, data)
    }

    fn brain_error(code: &str, message: &str) -> (&'static str, serde_json::Value) {
        let data = serde_json::json!({"code": code, "message": message});
        (crate::protocol::ev::ERROR, data)
    }

    #[test]
    fn a_run_whose_app_closed_says_so_and_keeps_the_brains_last_words() {
        let closed: fn(&fakes::FakeHandles) = |h| {
            h.alive.borrow_mut().clear();
            h.windows.borrow_mut().clear();
        };
        let say = |text: &str| ("say", serde_json::json!({"text": text}));
        for end in [None, Some("stopped")] {
            let later: Vec<_> = [task("active"), say("The total is 42.")]
                .into_iter()
                .chain(end.map(task))
                .collect();
            // A line reached it: "close the app" did what was asked.
            assert_eq!(
                end_of_task(&["click 200 200"], &later, closed),
                (Ok(()), vec!["The total is 42.".to_string(), APP_CLOSED.to_string()]),
                "{end:?}"
            );
            // Nothing was done yet: somebody else closed it.
            assert_eq!(
                end_of_task(&["wait 1"], &later, closed).0,
                Err(APP_CLOSED.to_string()),
                "{end:?}"
            );
        }
        // The brain says the task is done: it is.
        assert_eq!(
            end_of_task(&[], &[task("active"), task("done")], closed),
            (Ok(()), vec![])
        );
        // Its error about pictures that stopped is not the reason; the closed app is.
        let stuck = [brain_error("stuck", "nothing changed"), task("stopped")];
        assert_eq!(end_of_task(&[], &stuck, closed).0, Err(APP_CLOSED.to_string()));
    }

    #[test]
    fn a_window_out_of_sight_is_named_when_the_task_stops() {
        let hidden: fn(&fakes::FakeHandles) = |h| h.windows.borrow_mut().clear();
        assert_eq!(end_of_task(&[], &[task("stopped")], hidden).0, Err(APP_HIDDEN.into()));
        // It may come back, so only the brain ends the task.
        assert_eq!(end_of_task(&[], &[task("active")], hidden).0, Err(TASK_TIMEOUT.into()));
        // The brain's own reason comes first.
        let refused = [brain_error("error", "no credit"), task("stopped")];
        assert_eq!(end_of_task(&[], &refused, hidden).0, Err("no credit".into()));
    }

    #[test]
    fn a_stopped_task_gives_the_brains_own_error() {
        let ends = |later: &[(&str, serde_json::Value)]| end_of_task(&[], later, |_| {}).0;
        let why = "Model call failed: no OpenRouter API key";
        assert_eq!(ends(&[brain_error("error", why), task("stopped")]), Err(why.into()));
        let stopped = || Err("task stopped".to_string());
        assert_eq!(ends(&[task("stopped")]), stopped());
        // An error of the session, or of an earlier turn, is not the reason.
        assert_eq!(ends(&[brain_error("insert", "x"), task("stopped")]), stopped());
        assert_eq!(
            ends(&[brain_error("error", "old"), task("active"), task("stopped")]),
            stopped()
        );
        // What was typed is not printed.
        let typed = ends(&[brain_error("instant", "refused: type \"hunter2\""), task("stopped")]);
        assert!(!typed.unwrap_err().contains("hunter2"));
    }

    #[test]
    fn only_a_line_that_reached_the_app_counts() {
        let result = |ok, via: &str, error: Option<&str>| CommandResult {
            cmd_id: "c_1".into(),
            ok,
            at: 1.0,
            error: error.map(String::from),
            observed: ok.then(|| serde_json::json!({ "via": via })),
        };
        assert!(reached_the_app(&result(true, "pid-events", None)));
        assert!(!reached_the_app(&result(true, "noop", None)));
        assert!(!reached_the_app(&result(true, "dry-run", None)));
        assert!(reached_the_app(&result(
            false,
            "",
            Some("uia: act: Catastrophic failure")
        )));
        assert!(!reached_the_app(&result(false, "", Some("stale_target"))));
    }

    #[test]
    fn a_windows_run_without_a_first_picture_sends_no_request() {
        use crate::protocol::{encode, ev};
        use serde_json::json;

        // (client, the grab fails, the window is there) -> what the run says.
        let run = |client: &str, grab_fail: Option<&str>, window: bool| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("ws://{}/v1/session", listener.local_addr().unwrap());
            let brain = std::thread::spawn(move || {
                let mut ws = tungstenite::accept(listener.accept().unwrap().0).unwrap();
                ws.read().unwrap();
                let created = json!({"session": "s_1", "brain": "test"});
                let text = encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created);
                ws.send(tungstenite::Message::text(text)).unwrap();
                let mut asked = false;
                while let Ok(m) = ws.read() {
                    asked |= m.is_text() && m.to_text().unwrap().contains(ev::INPUT_TEXT_APPEND);
                }
                asked
            });
            let args = [
                "--fake",
                "--brain",
                &url,
                "--private",
                "Fix",
                "--text",
                "hi",
                "--seconds",
                "1",
            ];
            let args = parse_args(&s(&args)).unwrap();
            let (backends, h) = fakes::backends(Some(FAKE_TARGET));
            *h.grab_fail.borrow_mut() = grab_fail.map(String::from);
            if !window {
                h.windows.borrow_mut().clear();
            }
            let result = run_with_output(client, &args, backends, RunHooks::fake(), |_| {});
            (result.unwrap_err(), brain.join().unwrap())
        };
        let (why, asked) = run("freefall-windows/0.2", Some("capture: device reset"), true);
        assert_eq!(
            why,
            "Freefall could not take a picture of \"Fix\", so nothing was asked: capture: device reset"
        );
        assert!(!asked);
        assert!(!run("freefall-windows/0.2", None, false).1);
        assert!(no_first_frame("Fix", true, None).starts_with("no visible window of \"Fix\""));
        // On X11 the first repaint can still come.
        assert!(run("freefall-linux/0.2", None, false).1);
    }

    #[test]
    fn dry_run_is_the_default_and_drive_is_refused() {
        let a = parse_args(&s(&["--fake", "--text", "hi"])).unwrap();
        assert_eq!(
            (a.mode, a.fake, a.brain.as_str()),
            (Mode::DryRun, true, DEFAULT_BRAIN_URL)
        );
        assert!(parse_args(&s(&["--text", "  "])).is_err());
        assert!(
            parse_args(&s(&["--mode", "drive"]))
                .unwrap_err()
                .contains("--drive-consent")
        );
        let drive = parse_args(&s(&["--mode", "drive", "--drive-consent", "--text", "hi"])).unwrap();
        assert!(drive.mode == Mode::Drive && drive.drive_consent);
        assert!(
            parse_args(&s(&["--drive-consent"])).is_err(),
            "consent only goes with drive"
        );
        assert!(
            parse_args(&s(&["--mode", "background"]))
                .unwrap_err()
                .contains("--private"),
            "full screen binds no app, so background could never act"
        );
        for mode in ["dry-run", "guide"] {
            assert!(parse_args(&s(&["--mode", mode])).is_ok(), "{mode} needs no --private");
        }
        assert!(parse_args(&s(&["--mode"])).is_err());
        assert!(parse_args(&s(&["--bogus"])).is_err());
        assert_eq!(
            parse_args(&s(&["--mode", "background", "--private", "FixtureApp"]))
                .unwrap()
                .private
                .as_deref(),
            Some("FixtureApp")
        );
    }
}
