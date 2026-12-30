//! The real Linux backends against Xvfb, at-spi2-core, two GTK windows
//! (one the target, one stacked over it) and an optional Qt entry. Run by
//! `clients/linux/scripts/e2e.sh`, which starts all of that on a Linux
//! machine (CI: ubuntu-latest). Skipped unless FREEFALL_LINUX_E2E=1, and
//! compiled only on Linux.
//!
//! Everything happens on the virtual X server: nothing on a real screen is
//! captured, and XTest only types into Xvfb.

#![cfg(target_os = "linux")]

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use freefall_client_core::backend::{Accessibility, AxAction, Capture, Input};
use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::privacy::{CaptureScope, ProcessProbe, TargetBinding, element_table, plan_capture};
use freefall_client_core::protocol::Mode;
use freefall_client_core::runner::{self, Args, FAKE_TARGET, RunHooks};
use freefall_client_core::safety::{EVENT_TAG, UserEventKind};
use freefall_linux::atspi_dbus::DbusSource;
use freefall_linux::ax::AtspiAx;
use freefall_linux::monitor::ChannelMonitor;
use freefall_linux::proc::ProcProbe;
use freefall_linux::x11::{X11, X11Capture, XTestInput, start_monitor};
use serde_json::Value;

/// The tests share one X server (one keyboard, one pointer): one at a time.
static X_SERVER: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    X_SERVER.lock().unwrap_or_else(|e| e.into_inner())
}

fn enabled() -> bool {
    if std::env::var("FREEFALL_LINUX_E2E").as_deref() == Ok("1") {
        return true;
    }
    eprintln!("skipped: run clients/linux/scripts/e2e.sh (sets FREEFALL_LINUX_E2E=1)");
    false
}

fn status(var: &str) -> Value {
    let path = std::env::var(var).unwrap_or_else(|_| panic!("{var} not set"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
    wait_for_value(what, || ok().then_some(()));
}

fn wait_for_value<T>(what: &str, mut read: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Some(value) = read() {
            return value;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("timed out waiting for {what}");
}

fn binding(var: &str) -> TargetBinding {
    let pid = status(var)["pid"].as_u64().unwrap() as u32;
    TargetBinding {
        pid,
        start_time: ProcProbe.start_time(pid).expect("fixture is running"),
    }
}

fn is_red(p: &[u8]) -> bool {
    p[0] > 150 && p[1] < 100 && p[2] < 100
}

#[test]
#[ignore = "run FREEFALL_QT_E2E=1 make e2e-linux with PyQt6 installed"]
fn qt_insert_text() {
    if !enabled() {
        return;
    }
    let target = binding("FREEFALL_QT_STATUS");
    let mut ax = AtspiAx::new(DbusSource::connect().unwrap(), Box::new(ProcProbe));
    // Showing the window and registering it on the accessibility bus are asynchronous.
    let entry = wait_for_value("Qt entry on AT-SPI", || {
        let size = [1280, 800];
        let tree = ax.tree(target, [0.0, 0.0, 1280.0, 800.0], size).unwrap();
        let (table, _) = element_table(&tree, target, size);
        table.into_iter().find(|e| e.title.as_deref() == Some("Name"))
    });

    // A byte count is too long for café; a scalar count drops the ! after the emoji.
    // One more insert checks the caret after the surrogate pair.
    let mut expected = String::new();
    for text in ["café", " 🙂!", " 李明"] {
        assert_eq!(ax.act(target, &entry, &AxAction::Insert(text.into())), Ok("ax-insert"));
        let actual = wait_for_value("Qt text change", || {
            let status = status("FREEFALL_QT_STATUS");
            let name = status["name"].as_str().unwrap();
            (name != expected).then(|| name.to_owned())
        });
        expected.push_str(text);
        assert_eq!(actual, expected, "QLineEdit after inserting {text:?}");
    }
}

#[test]
fn xvfb_end_to_end() {
    let _x = serial();
    if !enabled() {
        return;
    }
    // The whole run must stay on Xvfb: a Wayland session left in the
    // environment would send the client to the real screen's portal.
    let server = freefall_linux::display::detect(&|k| std::env::var(k).ok());
    assert_eq!(
        server,
        freefall_linux::display::DisplayServer::X11,
        "e2e.sh must clear WAYLAND_DISPLAY and XDG_SESSION_TYPE"
    );
    let target = binding("FREEFALL_FIXTURE_STATUS");
    let other = binding("FREEFALL_OTHER_STATUS");

    // 1. Window list: both fixtures, owned by pid plus start time.
    let x = X11::connect().unwrap();
    let pointer_before = x.pointer().unwrap();
    let mut full = X11Capture::new(X11::connect().unwrap(), None).unwrap();
    let windows = full.windows();
    assert!(
        windows.iter().any(|w| w.owner == target && w.on_screen),
        "target window listed: {windows:?}"
    );
    assert!(
        windows.iter().any(|w| w.owner == other && w.on_screen),
        "other window listed"
    );
    let displays = full.displays();
    assert_eq!(displays.len(), 1);
    let bounds = full.display_bounds(1).unwrap();
    assert_eq!(bounds, [0.0, 0.0, 1280.0, 800.0]);

    // 2. Full screen (the default): the whole display, other apps included.
    let plan = plan_capture(&CaptureScope::FullScreen { display: 1 }, bounds, &windows).unwrap();
    let (canvas, owner) = full.grab_canvas(1, &plan).unwrap();
    assert_eq!((canvas.width, canvas.height, owner), (1280, 800, None));
    assert!(
        canvas.rgb.chunks(3).any(is_red),
        "the other app shows in a full-screen frame"
    );
    let frame = full.grab(1, &plan).unwrap();
    assert_eq!(&frame.jpeg[..2], &[0xff, 0xd8]);

    // 3. Private mode: only the target's own pixels, even where the other
    //    window covers it; black everywhere else.
    let scope = CaptureScope::Private {
        display: 1,
        binding: target,
        name: "freefall-fixture".into(),
    };
    let mut private = X11Capture::new(X11::connect().unwrap(), Some(target)).unwrap();
    // The target's window counts only once Damage reports the app redrew it
    // after the redirect; until then there is no Private frame at all.
    let mut seen_unpainted = false;
    wait_for("the target's first paint", || {
        let on = private.windows().iter().any(|w| w.owner == target && w.on_screen);
        seen_unpainted |= !on;
        on
    });
    eprintln!("private: target unpainted on the first listing: {seen_unpainted}");
    let plan = plan_capture(&scope, bounds, &private.windows()).unwrap();
    assert_eq!(plan.windows, Some(1));
    let (canvas, owner) = private.grab_canvas(1, &plan).unwrap();
    assert_eq!(owner, Some(target));
    assert!(
        !canvas.rgb.chunks(3).any(is_red),
        "no pixel of the other app in a Private frame"
    );
    assert_eq!(&canvas.rgb[..3], &[0, 0, 0], "the padding around the window is black");
    assert!(
        canvas.rgb.chunks(3).filter(|p| p[2] > 150 && p[0] < 100).count() > 1000,
        "the target's blue shows"
    );

    // 4. Accessibility: the target only; the password field is listed by
    // role and frame only, never its name or text.
    let mut ax = AtspiAx::new(DbusSource::connect().unwrap(), Box::new(ProcProbe));
    let size = [canvas.width, canvas.height];
    let tree = ax.tree(target, plan.region, size).unwrap();
    let (table, _) = element_table(&tree, target, size);
    let titles: Vec<String> = table.iter().filter_map(|e| e.title.clone()).collect();
    assert!(
        titles.contains(&"Press me".into()) && titles.contains(&"Name".into()),
        "{titles:?}"
    );
    assert!(
        !titles.contains(&"Password".into()),
        "password field listed: {titles:?}"
    );
    let pw: Vec<_> = table.iter().filter(|e| e.role == "password").collect();
    assert_eq!(pw.len(), 1, "the password field is listed by role: {table:?}");
    assert!(pw[0].title.is_none() && pw[0].value.is_none());
    let dump = serde_json::to_string(&table).unwrap();
    assert!(!dump.contains("hunter2"), "the password text leaked");

    // 5. Background mode acts through AT-SPI without the pointer.
    let el = |t: &str| table.iter().find(|e| e.title.as_deref() == Some(t)).unwrap().clone();
    // Counted from here: the drive tests below press the same button.
    let before = status("FREEFALL_FIXTURE_STATUS")["pressed"].as_i64().unwrap();
    assert_eq!(ax.act(target, &el("Press me"), &AxAction::Press), Ok("ax-press"));
    wait_for("the press", || {
        status("FREEFALL_FIXTURE_STATUS")["pressed"].as_i64().unwrap() == before + 1
    });
    assert_eq!(ax.act(target, &el("Name"), &AxAction::Focus), Ok("ax-focus"));
    // GTK can acknowledge InsertText after inserting only a UTF-8 prefix.
    // Read back the entire field, including a further insert after the emoji.
    let mut name = String::new();
    for text in ["Ada", " 李明🙂", " é!"] {
        assert_eq!(
            ax.act(target, &el("Name"), &AxAction::Insert(text.into())),
            Ok("ax-insert")
        );
        name.push_str(text);
        wait_for(&format!("Name to contain exactly {name:?}"), || {
            status("FREEFALL_FIXTURE_STATUS")["name"] == name.as_str()
        });
    }
    assert_eq!(status("FREEFALL_OTHER_STATUS")["name"], "");
    assert_eq!(
        status("FREEFALL_OTHER_STATUS")["pressed"],
        0,
        "the other app was not touched"
    );
    assert_eq!(x.pointer().unwrap(), pointer_before, "the pointer did not move");

    // 6. Esc twice monitor: XInput2 raw events arrive, and XTest (agent)
    //    input is tagged so it never counts as the user's.
    let (mut monitor, tx) = ChannelMonitor::new();
    start_monitor(tx).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let mut xtest = XTestInput::new(X11::connect().unwrap()).unwrap();
    let esc = [
        PlannedEvent::KeyDown { key: "escape".into() },
        PlannedEvent::KeyUp { key: "escape".into() },
    ];
    xtest.post(&esc, Mode::Drive, None).unwrap();
    let mut seen = Vec::new();
    wait_for("the raw Escape", || {
        seen.extend(monitor.drain());
        seen.iter().any(|u| u.kind == UserEventKind::KeyDown { escape: true })
    });
    assert!(
        seen.iter().all(|u| u.tag == EVENT_TAG),
        "XTest input is tagged as the agent's: {seen:?}"
    );

    // 7. The whole client against the real brain (fake model), Private mode.
    if let Ok(python) = std::env::var("FREEFALL_PYTHON") {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
        let fixture = PathBuf::from(std::env::var_os("FREEFALL_FIXTURE_STATUS").unwrap());
        let data = fixture.parent().unwrap().join("brain");
        std::fs::create_dir_all(&data).unwrap();
        let mut brain = Command::new(python)
            .arg(root.join("clients/scripts/fake_brain.py"))
            .arg("--data-dir")
            .arg(&data)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(brain.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let port = line.trim().strip_prefix("PORT ").unwrap().to_string();
        let real = freefall_linux::real_backends(Mode::DryRun, Some("freefall-fixture")).unwrap_or_else(|err| {
            let x11 = X11::connect().unwrap().candidates(&ProcProbe);
            let atspi = DbusSource::connect().map(|mut d| d.app_names()).unwrap_or_default();
            panic!("{err}\nX11 candidates: {x11:?}\nAT-SPI apps: {atspi:?}")
        });
        assert_eq!(real.target, Some(target), "--private resolved to the fixture");
        let args = Args {
            brain: format!("ws://127.0.0.1:{port}/v1/session"),
            text: Some("show me a dry run".into()),
            mode: Mode::DryRun,
            private: Some("freefall-fixture".into()),
            fake: false,
            seconds: 20,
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
        assert!(real.monitor.is_some(), "the XInput2 monitor started");
        let monitor = freefall_linux::require_monitor(Mode::DryRun, real.monitor).unwrap();
        let hooks = RunHooks {
            target: real.target.unwrap_or(FAKE_TARGET),
            user_events: freefall_linux::user_monitor(monitor),
            // Xvfb: a virtual screen, nothing of this computer.
            consent: None,
            owner_token: None,
            window_changed: real.window_changed,
            ..RunHooks::fake()
        };
        let out = runner::run_with(freefall_linux::CLIENT_NAME, &args, real.backends, hooks).unwrap();
        drop(brain.stdin.take());
        let _ = brain.wait();
        assert!(out[0].starts_with("session "), "{out:?}");
        assert!(!out.iter().any(|l| l.contains("timed out")), "{out:?}");
    }
}

// ---------------------------------------------------------------- Drive mode

use freefall_client_core::media;
use freefall_client_core::safety::UserEvent;
use freefall_client_core::transport::{Incoming, MemTransport, Transport, mem_pair};
use freefall_client_core::{Client, ClientConfig};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::ConnectionExt;

/// A scripted brain on an in-memory transport (as the core's session tests).
struct Brain(MemTransport);

impl Brain {
    fn say(&mut self, kind: &str, data: Value) {
        let env = json!({"type": kind, "id": "evt_b", "session": "s_1", "ts": 1.0, "data": data});
        self.0.send_text(env.to_string()).unwrap();
    }
    fn next(&mut self) -> (String, Value) {
        match self
            .0
            .recv(Duration::from_millis(500))
            .unwrap()
            .expect("client sent nothing")
        {
            Incoming::Text(t) => {
                let v: Value = serde_json::from_str(&t).unwrap();
                (v["type"].as_str().unwrap().to_string(), v["data"].clone())
            }
            Incoming::Binary(b) => {
                let (kind, ..) = media::decode(&b).unwrap();
                ("media".into(), json!({ "kind": kind as u8 }))
            }
            Incoming::Closed => panic!("closed"),
        }
    }
    /// Skip frames and metadata until `kind`.
    fn expect(&mut self, kind: &str) -> Value {
        for _ in 0..20 {
            let (k, d) = self.next();
            if k == kind {
                return d;
            }
        }
        panic!("never saw {kind}");
    }
}

/// Is the Shift key down on the X server right now?
fn shift_is_down() -> bool {
    let (conn, _) = x11rb::connect(None).unwrap();
    let setup = conn.setup();
    let (min, max) = (setup.min_keycode, setup.max_keycode);
    let map = conn.get_keyboard_mapping(min, max - min + 1).unwrap().reply().unwrap();
    let per = map.keysyms_per_keycode as usize;
    let codes: Vec<u8> = (0..=(max - min) as usize)
        .filter(|i| map.keysyms[i * per..(i + 1) * per].contains(&0xffe1))
        .map(|i| min + i as u8)
        .collect();
    let keys = conn.query_keymap().unwrap().reply().unwrap().keys;
    codes.iter().any(|c| keys[(*c / 8) as usize] & (1 << (*c % 8)) != 0)
}

struct DriveSession {
    client: Client<MemTransport>,
    brain: Brain,
    /// Set to feed the session a user takeover or Esc twice.
    user: Arc<AtomicBool>,
    user_events: Arc<std::sync::Mutex<Vec<UserEvent>>>,
    button: (i64, i64),
}

fn drive_session(consent: bool) -> DriveSession {
    let target = binding("FREEFALL_FIXTURE_STATUS");
    let real = freefall_linux::real_backends(Mode::Drive, None).expect("the real Linux backends");
    let bounds = real.backends.capture.display_bounds(1).unwrap();
    let size = [bounds[2] as u32, bounds[3] as u32];
    // The button's place in the frame, from the accessibility tree.
    let mut ax = AtspiAx::new(DbusSource::connect().unwrap(), Box::new(ProcProbe));
    let tree = ax.tree(target, bounds, size).unwrap();
    fn find<'a>(
        nodes: &'a [freefall_client_core::privacy::AxNode],
        title: &str,
    ) -> Option<&'a freefall_client_core::privacy::AxNode> {
        nodes.iter().find_map(|n| {
            if n.title.as_deref() == Some(title) {
                Some(n)
            } else {
                find(&n.children, title)
            }
        })
    }
    let node = find(&tree, "Press me").unwrap_or_else(|| panic!("the fixture's button in {tree:#?}"));
    // The other fixture window is stacked over part of the target: click the
    // left edge of the button, which it does not cover.
    eprintln!("button rect {:?}", node.rect);
    let button = (node.rect[0] + 6, node.rect[1] + node.rect[3] / 2);

    let (client_end, brain_end) = mem_pair();
    let mut cfg = ClientConfig::new(freefall_linux::CLIENT_NAME);
    cfg.mode = Mode::Drive;
    cfg.drive_consent = consent;
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut client = Client::new(cfg, client_end, real.backends);
    // The real XInput2 monitor, plus scripted user input: XTest events (which
    // is how any test can make input here) are always tagged as the agent's.
    let monitor = freefall_linux::require_monitor(Mode::Drive, real.monitor).expect("a stop monitor");
    let mut real_monitor = freefall_linux::user_monitor(monitor);
    let user = Arc::new(AtomicBool::new(false));
    let user_events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let queued = user_events.clone();
    client.set_user_monitor(Box::new(move || {
        let mut v = real_monitor();
        v.append(&mut queued.lock().unwrap());
        v
    }));
    client.start(Duration::from_secs(2)).unwrap();
    assert!(client.capture_once().unwrap(), "a real frame of the display");
    brain.expect("session.create");
    DriveSession {
        client,
        brain,
        user,
        user_events,
        button,
    }
}

fn pump(c: &mut Client<MemTransport>) {
    c.pump(Duration::from_millis(200)).unwrap();
}

#[test]
fn xvfb_drive_clicks_the_real_button_only_with_consent() {
    let _x = serial();
    if !enabled() {
        return;
    }
    let before = status("FREEFALL_FIXTURE_STATUS")["pressed"].as_i64().unwrap();
    let mut s = drive_session(true);
    let (bx, by) = s.button;
    s.brain.say(
        "computer.commands",
        json!({"cmds": [{"cmd_id": "c1", "line": format!("click {bx} {by}"), "frame_seq": 1, "mode": "drive"}]}),
    );
    pump(&mut s.client);
    let r = s.brain.expect("computer.command.results");
    assert_eq!(r["results"][0]["ok"], json!(true), "{r}");
    assert_eq!(r["results"][0]["observed"]["via"], json!("hid-events"));
    wait_for("the real click", || {
        status("FREEFALL_FIXTURE_STATUS")["pressed"].as_i64().unwrap() == before + 1
    });
    assert_eq!(
        status("FREEFALL_OTHER_STATUS")["pressed"],
        0,
        "the other app was not touched"
    );

    // No consent: the client itself refuses, and nothing moves.
    let mut s = drive_session(false);
    let (bx, by) = s.button;
    s.brain.say(
        "computer.commands",
        json!({"cmds": [{"cmd_id": "c1", "line": format!("click {bx} {by}"), "frame_seq": 1, "mode": "drive"}]}),
    );
    pump(&mut s.client);
    let r = s.brain.expect("computer.command.results");
    assert_eq!(r["results"][0]["ok"], json!(false), "{r}");
    assert!(
        r["results"][0]["error"]
            .as_str()
            .unwrap()
            .contains("drive needs consent"),
        "{r}"
    );
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        status("FREEFALL_FIXTURE_STATUS")["pressed"].as_i64().unwrap(),
        before + 1,
        "no second click"
    );
}

fn move_events() -> Vec<UserEvent> {
    (0..4)
        .map(|i| UserEvent {
            kind: UserEventKind::MouseMove,
            tag: 0,
            t: i as f64 * 0.02,
        })
        .collect()
}

#[test]
fn xvfb_drive_takeover_lets_go_of_a_held_key_and_drops_the_rest() {
    let _x = serial();
    if !enabled() {
        return;
    }
    let before = status("FREEFALL_FIXTURE_STATUS")["pressed"].as_i64().unwrap();
    let mut s = drive_session(true);
    let (bx, by) = s.button;
    s.brain.say(
        "computer.commands",
        json!({"cmds": [
            {"cmd_id": "h1", "line": "hold shift", "frame_seq": 1, "mode": "drive"},
            {"cmd_id": "w1", "line": "wait 5000", "frame_seq": 1, "mode": "drive"},
            {"cmd_id": "c1", "line": format!("click {bx} {by}"), "frame_seq": 1, "mode": "drive"}
        ]}),
    );
    pump(&mut s.client);
    let r = s.brain.expect("computer.command.results");
    assert_eq!(r["results"][0]["cmd_id"], json!("h1"));
    assert!(shift_is_down(), "the agent holds Shift on the X server");
    // The user moves the pointer: the takeover rule.
    s.user_events.lock().unwrap().extend(move_events());
    s.user.store(true, Ordering::SeqCst);
    pump(&mut s.client);
    let nack = s.brain.expect("computer.input.nack");
    assert_eq!(nack["scope"], json!("user-input"), "{nack}");
    assert_eq!(nack["released"], json!(["shift"]), "{nack}");
    assert!(!shift_is_down(), "Shift is up on the X server after the takeover");
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(
        status("FREEFALL_FIXTURE_STATUS")["pressed"].as_i64().unwrap(),
        before,
        "the queued click never ran"
    );
}

#[test]
fn xvfb_drive_esc_twice_stops_everything_and_releases() {
    let _x = serial();
    if !enabled() {
        return;
    }
    let mut s = drive_session(true);
    s.brain.say(
        "computer.commands",
        json!({"cmds": [
            {"cmd_id": "h1", "line": "hold shift", "frame_seq": 1, "mode": "drive"},
            {"cmd_id": "w1", "line": "wait 5000", "frame_seq": 1, "mode": "drive"}
        ]}),
    );
    pump(&mut s.client);
    assert!(shift_is_down());
    let esc = |t| UserEvent {
        kind: UserEventKind::KeyDown { escape: true },
        tag: 0,
        t,
    };
    s.user_events.lock().unwrap().extend([esc(0.0), esc(0.2)]);
    pump(&mut s.client);
    // The first Esc while the agent is busy is a takeover; the second is the stop.
    let first = s.brain.expect("computer.input.nack");
    assert_eq!(first["scope"], json!("user-input"), "{first}");
    let nack = s.brain.expect("computer.input.nack");
    assert_eq!(nack["scope"], json!("escape"), "{nack}");
    assert!(!shift_is_down(), "Shift is up on the X server after Esc twice");
    assert!(s.client.stopped());
    // Stopped for good: a later click is refused.
    let (bx, by) = s.button;
    s.brain.say(
        "computer.commands",
        json!({"cmds": [{"cmd_id": "c2", "line": format!("click {bx} {by}"), "frame_seq": 1, "mode": "drive"}]}),
    );
    pump(&mut s.client);
    let r = s.brain.expect("computer.command.results");
    assert_eq!(r["results"][0]["ok"], json!(false), "{r}");
}
