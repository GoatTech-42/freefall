//! The app's bridge and launcher against the real Python brain with the
//! scripted fake model (`clients/scripts/fake_brain.py`), over loopback.
//! Fake OS backends: nothing on this machine is captured or touched.
//!
//! Runs when FREEFALL_PYTHON points at a Python with the brain installed
//! (`make test-clients` sets it); skipped otherwise, with a message.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use freefall_app_core::brain::{BrainManager, BrainStatus, START_WAIT};
use freefall_app_core::bridge::{Bridge, BridgeConfig, EventSink, NullSink, TaskInfo, TaskState};
use freefall_app_core::keys::KeyStore;
use freefall_app_core::memory::Memory;
use freefall_app_core::os::FakeFactory;
use freefall_app_core::overlay::OverlayModel;
use freefall_client_core::ui::{CompanionState, DrawOp};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
}

fn python() -> Option<String> {
    let p = std::env::var("FREEFALL_PYTHON").ok();
    if p.is_none() {
        eprintln!("skipped: set FREEFALL_PYTHON to a Python with the brain installed");
    }
    p
}

struct Server {
    child: Child,
    url: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let end = Instant::now() + Duration::from_secs(3);
        while Instant::now() < end {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn fake_brain(python: &str) -> Server {
    start_brain(python, None)
}

/// The same with the fixture model that replays `script` (a file in the repo)
/// in place of Demo, which never sends input.
fn start_brain(python: &str, script: Option<&str>) -> Server {
    let data = root().join(".scratch/app-fake-brain");
    std::fs::create_dir_all(&data).unwrap();
    let mut command = Command::new(python);
    command
        .arg(root().join("clients/scripts/fake_brain.py"))
        .env_remove("FREEFALL_FAKE_SCRIPT_FILE");
    if let Some(script) = script {
        command
            .args(["--provider", "fake:scripted"])
            .env("FREEFALL_FAKE_SCRIPT_FILE", root().join(script));
    }
    let mut child = command
        .arg("--data-dir")
        .arg(&data)
        .current_dir(root())
        .env_remove("OPENAI_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("GEMINI_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("start the fake brain");
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let port = line
        .trim()
        .strip_prefix("PORT ")
        .unwrap_or_else(|| panic!("fake brain said {line:?}"))
        .to_string();
    Server {
        child,
        url: format!("ws://127.0.0.1:{port}/v1/session"),
    }
}

/// A brain stand-in that answers session.create and then never finishes
/// anything, so a task stays running until it is stopped.
fn silent_brain(python: &str) -> Server {
    let script = r#"
import asyncio, json, sys
from websockets.asyncio.server import serve
async def h(ws):
    try:
        async for m in ws:
            if isinstance(m, str) and '"session.create"' in m:
                await ws.send(json.dumps({"type": "session.created", "id": "e1", "session": "s1", "ts": 0,
                                          "data": {"session": "s1", "brain": "stub"}}))
    except Exception:
        pass
async def main():
    async with serve(h, "127.0.0.1", 0, origins=[None]) as s:
        print("PORT", s.sockets[0].getsockname()[1], flush=True)
        await asyncio.get_running_loop().run_in_executor(None, sys.stdin.read)
asyncio.run(main())
"#;
    let mut child = Command::new(python)
        .args(["-I", "-c", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("start the stand-in brain");
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let port = line.trim().strip_prefix("PORT ").unwrap().to_string();
    Server {
        child,
        url: format!("ws://127.0.0.1:{port}/v1/session"),
    }
}

fn bridge(url: &str, seconds: u64) -> Bridge {
    Bridge::new(
        BridgeConfig {
            brain_url: url.into(),
            seconds,
        },
        Arc::new(FakeFactory),
        Arc::new(NullSink),
    )
}

fn finished(b: &Bridge, id: u64) -> TaskInfo {
    let end = Instant::now() + Duration::from_secs(40);
    loop {
        let t = b.tasks().into_iter().find(|t| t.id == id).unwrap();
        if t.state != TaskState::Running || Instant::now() > end {
            return t;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

#[test]
fn a_dry_run_task_finishes_against_the_real_brain() {
    let Some(py) = python() else { return };
    let brain = fake_brain(&py);
    let b = bridge(&brain.url, 20);
    let id = b.ask("show me a dry run", "dry-run", None).unwrap();
    let t = finished(&b, id);
    assert_eq!(t.state, TaskState::Done, "{t:?}");
    assert!(t.lines.iter().any(|l| l.starts_with("session ")), "{:?}", t.lines);
    assert!(
        t.lines.iter().any(|l| l.starts_with("say:") && l.contains("dry run")),
        "{:?}",
        t.lines
    );
    assert!(t.lines.iter().any(|l| l.contains("ok=true")), "{:?}", t.lines);
}

/// The brain runs "1. ... 2. ..." as two tasks (its tasks/queue.py): the run
/// ends after the last one, not the first.
#[test]
fn a_task_list_runs_every_task_against_the_real_brain() {
    let Some(py) = python() else { return };
    let brain = fake_brain(&py);
    let b = bridge(&brain.url, 20);
    let id = b
        .ask("1. show me a dry run\n2. show me another dry run", "dry-run", None)
        .unwrap();
    let t = finished(&b, id);
    assert_eq!(t.state, TaskState::Done, "{t:?}");
    let tasks: Vec<&String> = t.lines.iter().filter(|l| l.starts_with("task: ")).collect();
    assert_eq!(
        tasks,
        ["task: show me a dry run", "task: show me another dry run"],
        "{:?}",
        t.lines
    );
    assert_eq!(
        t.lines.iter().filter(|l| l.starts_with("say:")).count(),
        2,
        "{:?}",
        t.lines
    );
}

#[test]
fn guide_mode_also_runs() {
    let Some(py) = python() else { return };
    let brain = fake_brain(&py);
    let b = bridge(&brain.url, 20);
    let id = b.ask("show me a dry run", "guide", None).unwrap();
    assert_eq!(finished(&b, id).state, TaskState::Done);
}

#[test]
fn stop_ends_a_running_task_as_esc_twice() {
    let Some(py) = python() else { return };
    let brain = silent_brain(&py);
    let b = bridge(&brain.url, 60);
    let id = b.ask("never finishes", "dry-run", None).unwrap();
    // Wait until the session is up (its first line), then stop.
    let end = Instant::now() + Duration::from_secs(20);
    while !b.tasks()[0].lines.iter().any(|l| l.starts_with("session ")) {
        assert!(Instant::now() < end, "session never started: {:?}", b.tasks());
        std::thread::sleep(Duration::from_millis(30));
    }
    assert_eq!(b.ask("second", "dry-run", None).unwrap_err().code, "busy");
    assert!(b.stop(id));
    let t = finished(&b, id);
    assert_eq!(t.state, TaskState::Stopped, "{t:?}");
    assert!(t.lines.iter().any(|l| l.contains("Esc pressed twice")), "{:?}", t.lines);
}

#[test]
fn the_launcher_starts_the_brain_on_loopback_and_stops_it_on_shutdown() {
    let Some(py) = python() else { return };
    // Another test's server may take the port between picking it and starting
    // the brain: pick again when something already answers.
    let keys = KeyStore::memory();
    keys.set("OPENAI_API_KEY", "<TEST_KEY_NOT_REAL>").unwrap();
    let mut m;
    let mut status;
    let mut tries = 0;
    loop {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        m = BrainManager::new(&format!("ws://127.0.0.1:{port}/v1/session")).unwrap();
        // The key store is read only because a brain is started, and only as environment.
        status = m.ensure(
            Some(std::path::Path::new(&py)),
            || keys.brain_env(None),
            &[],
            START_WAIT,
        );
        tries += 1;
        if status != BrainStatus::Connected || tries >= 5 {
            break;
        }
    }
    assert_eq!(status, BrainStatus::Started, "{status:?}");
    assert_eq!(m.status(), BrainStatus::Started);
    m.shutdown();
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        matches!(m.status(), BrainStatus::Disconnected { .. }),
        "brain stopped on quit"
    );
    let _ = std::io::stdout().flush();
}

/// A brain stand-in that plays one task: label, drawings, a confirmation, and
/// its outcome depends on the user's answer.
fn scripted_brain(python: &str) -> Server {
    let script = include_str!("../../scripts/scripted_brain.py");

    let mut child = Command::new(python)
        .args(["-I", "-c", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("start the scripted brain");
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let port = line.trim().strip_prefix("PORT ").unwrap().to_string();
    Server {
        child,
        url: format!("ws://127.0.0.1:{port}/v1/session"),
    }
}

#[derive(Default)]
struct Rec(Mutex<Vec<OverlayModel>>);
impl EventSink for Rec {
    fn task_changed(&self, _: &TaskInfo) {}
    fn overlay_changed(&self, m: &OverlayModel) {
        self.0.lock().unwrap().push(m.clone());
    }
}

fn overlay_bridge(url: &str) -> (Bridge, Arc<Rec>) {
    let rec = Arc::new(Rec::default());
    let b = Bridge::new(
        BridgeConfig {
            brain_url: url.into(),
            seconds: 30,
        },
        Arc::new(FakeFactory),
        rec.clone(),
    );
    (b, rec)
}

fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

#[test]
fn the_overlay_shows_states_drawings_and_a_confirmation_the_user_approves() {
    let Some(py) = python() else { return };
    let brain = scripted_brain(&py);
    let (b, rec) = overlay_bridge(&brain.url);
    let id = b.ask("draw and send", "dry-run", None).unwrap();
    wait_for("the confirm pill", || b.overlay().confirm.is_some());
    let m = b.overlay();
    assert_eq!(m.state, CompanionState::Working);
    assert_eq!(m.confirm.as_ref().unwrap().summary, "press return (send)");
    assert!(
        matches!(&m.drawings[0].op, DrawOp::Circle { x, y, r, label } if (*x, *y, *r) == (100.5, 200.5, 30.0) && label.as_deref() == Some("here"))
    );
    assert!(matches!(m.drawings[1].op, DrawOp::Arrow { .. }));
    b.answer_confirm("k1", true); // "Now"
    let t = finished(&b, id);
    assert_eq!(t.state, TaskState::Done, "{t:?}");
    let end = b.overlay();
    assert_eq!(end.state, CompanionState::Done);
    assert_eq!(end.say.as_deref(), Some("approved"));
    assert!(end.confirm.is_none());
    assert_eq!(end.drawings.len(), 2, "Done keeps the drawings");
    let states: Vec<CompanionState> = rec.0.lock().unwrap().iter().map(|m| m.state).collect();
    assert!(states.contains(&CompanionState::Thinking) && states.contains(&CompanionState::Working));
}

#[test]
fn cancel_denies_and_the_brain_hears_it() {
    let Some(py) = python() else { return };
    let brain = scripted_brain(&py);
    let (b, _) = overlay_bridge(&brain.url);
    let id = b.ask("send it", "guide", None).unwrap();
    wait_for("the confirm pill", || b.overlay().confirm.is_some());
    b.answer_confirm("k1", false);
    assert_eq!(finished(&b, id).state, TaskState::Done);
    assert_eq!(b.overlay().say.as_deref(), Some("denied"));
}

#[test]
fn stop_while_the_pill_is_open_denies_it_and_clears_the_overlay() {
    let Some(py) = python() else { return };
    let brain = scripted_brain(&py);
    let (b, _) = overlay_bridge(&brain.url);
    let id = b.ask("send it", "dry-run", None).unwrap();
    wait_for("the confirm pill", || b.overlay().confirm.is_some());
    assert!(b.stop(id));
    let t = finished(&b, id);
    assert_eq!(t.state, TaskState::Stopped, "{t:?}");
    let m = b.overlay();
    assert_eq!(m.state, CompanionState::Paused);
    assert!(m.confirm.is_none() && m.drawings.is_empty());
}

#[test]
fn a_private_task_binds_the_picked_app() {
    let Some(py) = python() else { return };
    let brain = start_brain(&py, Some("clients/core/tests/private_background.txt"));
    let (b, _) = overlay_bridge(&brain.url);
    assert_eq!(b.list_apps().unwrap()[0].name, "FixtureApp");
    let id = b
        .ask("fill the message field", "background", Some("FixtureApp"))
        .unwrap();
    // The real brain asks before typing into an element it cannot identify:
    // the pill opens, and "Now" approves.
    wait_for("the confirm pill", || b.overlay().confirm.is_some());
    let k = b.overlay().confirm.unwrap().confirm_id;
    b.answer_confirm(&k, true);
    let t = finished(&b, id);
    assert_eq!(t.app.as_deref(), Some("FixtureApp"));
    assert_eq!(t.state, TaskState::Done, "{t:?}");
}

/// Demo is a dry run also with one app shared (public #3124): the task ends
/// with the brain's words, and nothing asks.
#[test]
fn demo_never_acts_in_a_picked_app() {
    let Some(py) = python() else { return };
    let brain = fake_brain(&py);
    let (b, _) = overlay_bridge(&brain.url);
    let id = b.ask("show me a dry run", "background", Some("FixtureApp")).unwrap();
    let t = finished(&b, id);
    assert_eq!(t.state, TaskState::Failed, "{t:?}");
    assert!(t.error.as_deref().is_some_and(|e| e.contains("dry-run only")), "{t:?}");
    assert!(b.overlay().confirm.is_none());
}

fn loud(secs: f64) -> Vec<i16> {
    (0..(24_000.0 * secs) as usize)
        .map(|i| ((i as f64 * 2.0 * std::f64::consts::PI * 300.0 / 24_000.0).sin() * 12_000.0) as i16)
        .collect()
}

#[test]
fn push_to_talk_reaches_the_real_brain_and_starts_the_spoken_task() {
    use freefall_app_core::mic::FakeMic;
    use freefall_app_core::voice::Ptt;
    let Some(py) = python() else { return };
    let brain = fake_brain(&py); // stt = fake:search: a scripted transcript
    let b = bridge(&brain.url, 30);
    let mic = FakeMic::default();
    let ptt = Ptt::new(b.clone(), Box::new(mic.clone()));
    ptt.press("dry-run", None).unwrap();
    assert!(mic.running_now(), "the microphone opens on the key");
    // The session has to be up before the brain takes audio; the bridge queues until then.
    for piece in loud(1.0).chunks(960) {
        mic.feed(piece);
        std::thread::sleep(Duration::from_millis(5));
    }
    ptt.release();
    assert!(!mic.running_now(), "and closes on release");
    let id = b.tasks()[0].id;
    let t = finished(&b, id);
    assert_eq!(t.state, TaskState::Done, "{t:?}");
    assert!(
        !t.text.is_empty(),
        "the spoken request is named after it is heard: {t:?}"
    );
    assert!(t.lines.iter().any(|l| l.starts_with("say:")), "{:?}", t.lines);
}

#[test]
fn silence_is_not_transcribed_and_the_voice_task_ends_with_the_reason() {
    use freefall_app_core::mic::FakeMic;
    use freefall_app_core::voice::Ptt;
    let Some(py) = python() else { return };
    let brain = fake_brain(&py);
    let b = bridge(&brain.url, 30);
    let mic = FakeMic::default();
    let ptt = Ptt::new(b.clone(), Box::new(mic.clone()));
    ptt.press("guide", None).unwrap();
    for piece in vec![0i16; 24_000].chunks(960) {
        mic.feed(piece);
    }
    ptt.release();
    let t = finished(&b, b.tasks()[0].id);
    assert_eq!(t.state, TaskState::Failed, "{t:?}");
    assert!(t.error.unwrap().contains("No speech heard"));
}

#[test]
fn the_brains_own_tools_answer_for_speech_models_and_notes() {
    use freefall_app_core::brain_cli::{BrainCli, NotesAction, SpeechRuntime};
    let Some(py) = python() else { return };
    let cli = BrainCli::new(std::path::Path::new(&py));
    let st = cli.speech_status().unwrap();
    // The runtime may or may not be installed here; the model list is the brain's four.
    assert!(matches!(
        st.runtime,
        SpeechRuntime::Ready | SpeechRuntime::NeedsRuntime | SpeechRuntime::Unavailable
    ));
    if st.runtime != SpeechRuntime::Unavailable {
        assert_eq!(st.models.len(), 4, "{st:?}");
    }
    // Read-only: listing never writes. (Add and remove touch the user's real notes file.)
    let notes = cli.notes(NotesAction::List).unwrap();
    assert!(notes.ok, "{notes:?}");
}

mod drive {
    use super::*;
    use freefall_app_core::os::{BackendFactory, Prepared};
    use freefall_app_core::owner::OwnerToken;
    use freefall_client_core::backend::Input;
    use freefall_client_core::plan::PlannedEvent;
    use freefall_client_core::privacy::TargetBinding;
    use freefall_client_core::protocol::Mode;
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// The fake backends with an input that counts what it was asked to post.
    struct Counting {
        posts: Arc<AtomicUsize>,
    }

    struct CountInput {
        inner: Box<dyn Input>,
        posts: Arc<AtomicUsize>,
    }

    impl Input for CountInput {
        fn name(&self) -> &'static str {
            self.inner.name()
        }
        fn post(
            &mut self,
            events: &[PlannedEvent],
            mode: Mode,
            target: Option<TargetBinding>,
        ) -> Result<&'static str, String> {
            self.posts.fetch_add(events.len(), Ordering::SeqCst);
            self.inner.post(events, mode, target)
        }
        fn held(&self) -> Vec<String> {
            self.inner.held()
        }
        fn release_all(&mut self) -> Result<Vec<String>, String> {
            self.inner.release_all()
        }
    }

    impl BackendFactory for Counting {
        fn client_name(&self) -> String {
            FakeFactory.client_name()
        }
        fn label(&self) -> &'static str {
            "fake"
        }
        fn build(&self, mode: Mode, private: Option<&str>) -> Result<Prepared, String> {
            let mut p = FakeFactory.build(mode, private)?;
            let posts = self.posts.clone();
            let inner = std::mem::replace(
                &mut p.backends.input,
                Box::new(freefall_client_core::fakes::FakeInput::default()),
            );
            p.backends.input = Box::new(CountInput { inner, posts });
            Ok(p)
        }
        fn list_apps(&self) -> Result<Vec<freefall_app_core::os::AppEntry>, String> {
            Ok(vec![])
        }
    }

    /// The real brain, started the way the app starts it (owner token on its
    /// stdin), with the scripted Demo model.
    fn owned_brain(py: &str) -> (BrainManager, String) {
        let mut tries = 0;
        loop {
            let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
            let url = format!("ws://127.0.0.1:{port}/v1/session");
            let mut m = BrainManager::new(&url).unwrap();
            let extra = ["--provider".to_string(), "fake:demo".to_string()];
            let status = m.ensure(Some(std::path::Path::new(py)), || Ok(vec![]), &extra, START_WAIT);
            tries += 1;
            if status == BrainStatus::Started {
                // The manager moves to the next port when this one looks taken: a
                // brain spawned by a parallel test can hold a copy of the probe
                // socket above until it execs.
                let url = m.url().to_string();
                return (m, url);
            }
            assert!(tries < 5 && status == BrainStatus::Connected, "{status:?}");
        }
    }

    fn run(consent: bool, mode: &str, with_owner: bool) -> (Result<u64, String>, usize, Option<TaskInfo>) {
        let py = python().unwrap();
        let (m, url) = owned_brain(&py);
        let posts = Arc::new(AtomicUsize::new(0));
        let b = Bridge::new(
            BridgeConfig {
                brain_url: url,
                seconds: 30,
            },
            Arc::new(Counting { posts: posts.clone() }),
            Arc::new(NullSink),
        );
        b.set_drive_consent(consent);
        if with_owner {
            b.set_owner(m.owner());
        }
        let out = match b.ask("show me a dry run", mode, None) {
            Err(e) => (Err(e.code.to_string()), 0, None),
            Ok(id) => {
                let t = finished(&b, id);
                (Ok(id), posts.load(Ordering::SeqCst), Some(t))
            }
        };
        drop(m);
        out
    }

    #[test]
    fn without_consent_drive_is_refused_and_nothing_is_posted() {
        if python().is_none() {
            return;
        }
        let (r, posts, _) = run(false, "drive", true);
        assert_eq!(r.unwrap_err(), "drive_gated");
        assert_eq!(posts, 0);
    }

    #[test]
    fn consent_without_the_brain_the_app_started_is_not_enough() {
        if python().is_none() {
            return;
        }
        let (r, posts, _) = run(true, "drive", false);
        assert_eq!(r.unwrap_err(), "drive_owner");
        assert_eq!(posts, 0);
    }

    /// The stand-in brain that verifies the owner proof with the brain's own HMAC.
    fn owner_stand_in(py: &str, token: &OwnerToken) -> super::Server {
        let mut child = Command::new(py)
            .args([
                "-I",
                std::concat!(env!("CARGO_MANIFEST_DIR"), "/../scripts/owner_brain.py"),
            ])
            .env("FREEFALL_OWNER_TOKEN", token.expose())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start the owner stand-in");
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let port = line
            .trim()
            .strip_prefix("PORT ")
            .unwrap_or_else(|| panic!("said {line:?}"))
            .to_string();
        super::Server {
            child,
            url: format!("ws://127.0.0.1:{port}/v1/session"),
        }
    }

    fn drive_run(consent: bool) -> (usize, TaskInfo) {
        let py = python().unwrap();
        let token = OwnerToken::new().unwrap();
        let brain = owner_stand_in(&py, &token);
        let posts = Arc::new(AtomicUsize::new(0));
        let b = Bridge::new(
            BridgeConfig {
                brain_url: brain.url.clone(),
                seconds: 30,
            },
            Arc::new(Counting { posts: posts.clone() }),
            Arc::new(NullSink),
        );
        b.set_owner(Some(token));
        b.set_drive_consent(consent);
        let mode = if consent { "drive" } else { "dry-run" };
        let id = b.ask("click", mode, None).unwrap();
        let t = finished(&b, id);
        (posts.load(Ordering::SeqCst), t)
    }

    #[test]
    fn with_consent_and_the_owner_proof_drive_posts_real_input_through_the_backend() {
        if python().is_none() {
            return;
        }
        let (posts, t) = drive_run(true);
        assert_eq!(t.state, TaskState::Done, "{t:?}");
        assert!(
            posts >= 2,
            "a click and a key went through the input backend: {posts} {t:?}"
        );
    }

    #[test]
    fn the_same_task_without_drive_posts_nothing() {
        if python().is_none() {
            return;
        }
        let (posts, t) = drive_run(false);
        assert_eq!(t.state, TaskState::Done, "{t:?}");
        assert_eq!(posts, 0);
    }

    #[test]
    fn dry_run_still_posts_nothing_even_with_consent() {
        if python().is_none() {
            return;
        }
        let (_, posts, t) = run(true, "dry-run", true);
        assert_eq!(t.unwrap().state, TaskState::Done);
        assert_eq!(posts, 0);
    }

    #[test]
    fn a_brain_the_app_started_serves_only_the_app() {
        let Some(py) = python() else { return };
        let (mut m, url) = owned_brain(&py);
        // A session with no proof (another local program) gets no session at all.
        let b = bridge(&url, 10);
        let id = b.ask("show me a dry run", "dry-run", None).unwrap();
        let t = finished(&b, id);
        assert_eq!(t.state, TaskState::Failed, "{t:?}");
        let error = t.error.unwrap();
        assert!(
            error.contains("serves only the Freefall that started it"),
            "{error}; {:?}",
            m.status()
        );
        drop(m);
    }
}

#[test]
fn memory_reaches_the_brain_before_the_request_and_not_when_off() {
    let Some(py) = python() else { return };
    let seen = root().join(".scratch/app-memory-seen.jsonl");
    std::fs::create_dir_all(seen.parent().unwrap()).unwrap();
    let script = r#"
import asyncio, json, sys
from websockets.asyncio.server import serve
async def h(ws):
    try:
        async for m in ws:
            if not isinstance(m, str):
                continue
            with open(sys.argv[1], "a") as f:
                f.write(m + "\n")
            if '"session.create"' in m:
                await ws.send(json.dumps({"type": "session.created", "id": "e1", "session": "s1", "ts": 0,
                                          "data": {"session": "s1", "brain": "stub"}}))
    except Exception:
        pass
async def main():
    async with serve(h, "127.0.0.1", 0, origins=[None]) as s:
        print("PORT", s.sockets[0].getsockname()[1], flush=True)
        await asyncio.get_running_loop().run_in_executor(None, sys.stdin.read)
asyncio.run(main())
"#;
    let run = |memory: Memory, text: &str| {
        let _ = std::fs::remove_file(&seen);
        let mut child = Command::new(&py)
            .args(["-I", "-c", script])
            .arg(&seen)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start the stand-in brain");
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let port = line.trim().strip_prefix("PORT ").unwrap().to_string();
        let server = Server {
            child,
            url: format!("ws://127.0.0.1:{port}/v1/session"),
        };
        let b = bridge(&server.url, 2).with_memory(memory);
        let id = b.ask(text, "dry-run", None).unwrap();
        finished(&b, id);
        std::fs::read_to_string(&seen).unwrap()
    };
    let memory = Memory::in_memory();
    memory.set_on(true);
    memory.record("I prefer dark mode");
    let wire = run(memory.clone(), "open Notepad");
    let sent = wire.find("\"memory.set\"").expect("memory.set");
    assert!(
        sent < wire.find("\"input.text.append\"").expect("the request"),
        "{wire}"
    );
    let line = wire.lines().find(|l| l.contains("\"memory.set\"")).unwrap();
    // The request itself is not part of its own history.
    assert!(line.contains("dark mode") && !line.contains("Notepad"), "{line}");
    assert!(memory.context().unwrap().contains("open Notepad"));
    memory.set_on(false);
    assert!(!run(memory, "open Paint").contains("\"memory.set\""));
}
