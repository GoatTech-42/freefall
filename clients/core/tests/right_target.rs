//! A line runs on what the model saw or not at all: the frame, the window, the
//! list row, the dialog, the field and the focus it was planned on. And what
//! only moves on by itself (a clock, a count, a caret, this client's own
//! typing) never stops it. Fake OS backends; nothing on this machine is
//! captured or touched.

use std::time::Duration;

use freefall_client_core::fakes::{self, FakeHandles};
use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::privacy::{AxNode, CaptureScope, TargetBinding, WindowInfo};
use freefall_client_core::protocol::*;
use freefall_client_core::safety::{Decision, UserEvent, UserEventKind};
use freefall_client_core::transport::{Incoming, MemTransport, Transport, mem_pair};
use freefall_client_core::ui::UiEvent;
use freefall_client_core::{Client, ClientConfig};
use serde_json::{Value, json};

const APP: TargetBinding = TargetBinding {
    pid: 4242,
    start_time: 1,
};
const T: Duration = Duration::from_millis(200);
const STALE: &str = "stale_target";

/// A session, the brain's end of it, and the fakes behind it.
struct Rig {
    c: Client<MemTransport>,
    brain: MemTransport,
    h: FakeHandles,
    mode: Mode,
}

/// What the client sent since the last look, frames left out.
type Sent = Vec<(String, Value)>;

impl Rig {
    fn new(mode: Mode, private: bool) -> Rig {
        let (end, mut brain) = mem_pair();
        let (backends, h) = fakes::backends(private.then_some(APP));
        let mut cfg = ClientConfig::new("freefall-windows/0.1");
        cfg.mode = mode;
        cfg.drive_consent = mode == Mode::Drive;
        if private {
            cfg.scope = CaptureScope::Private {
                display: 1,
                binding: APP,
                name: "FixtureApp".into(),
            };
        }
        say(
            &mut brain,
            "session.created",
            json!({"session": "s_1", "brain": "test"}),
        );
        let mut c = Client::new(cfg, end, backends);
        c.start(Duration::from_secs(1)).unwrap();
        let mut rig = Rig { c, brain, h, mode };
        rig.sent();
        rig
    }

    /// With this tree on screen, one frame and its table sent.
    fn showing(mode: Mode, tree: Vec<AxNode>) -> Rig {
        let mut rig = Rig::new(mode, true);
        *rig.h.tree.borrow_mut() = tree;
        rig.capture();
        rig
    }

    fn sent(&mut self) -> Sent {
        let mut out = Vec::new();
        while let Some(m) = self.brain.recv(Duration::ZERO).unwrap() {
            if let Incoming::Text(t) = m {
                let v: Value = serde_json::from_str(&t).unwrap();
                out.push((v["type"].as_str().unwrap().to_string(), v["data"].clone()));
            }
        }
        out
    }

    fn capture(&mut self) -> Sent {
        assert!(self.c.capture_once().unwrap());
        self.sent()
    }

    /// Run lines planned on `frame` (numbered ones on `table`); the error of
    /// each, or "ok".
    fn run_on(&mut self, frame: u32, table: &str, lines: &[&str]) -> Vec<String> {
        let cmds: Vec<Value> = lines
            .iter()
            .enumerate()
            .map(|(i, line)| {
                let mut c =
                    json!({"cmd_id": format!("c{i}"), "line": line, "frame_seq": frame, "mode": self.mode.as_str()});
                if let Some(n) = line.split('#').nth(1) {
                    let n: u32 = n.split(' ').next().unwrap().parse().unwrap();
                    c["element"] = json!({"table": table, "n": n});
                }
                c
            })
            .collect();
        say(&mut self.brain, "computer.commands", json!({ "cmds": cmds }));
        self.c.pump(T).unwrap();
        self.sent()
            .into_iter()
            .filter(|(kind, _)| kind == "computer.command.results")
            .flat_map(|(_, d)| d["results"].as_array().unwrap().clone())
            .map(|r| r["error"].as_str().unwrap_or("ok").to_string())
            .collect()
    }

    fn run(&mut self, line: &str) -> String {
        self.run_on(1, "t1", &[line]).remove(0)
    }

    fn posted(&self) -> Vec<String> {
        self.h.posted.borrow().iter().map(|(_, e)| e.to_string()).collect()
    }
}

fn say(brain: &mut MemTransport, kind: &str, data: Value) {
    let env = json!({"type": kind, "id": "evt_b", "session": "s_1", "ts": 1.0, "data": data});
    brain.send_text(env.to_string()).unwrap();
}

fn node(role: &str, title: &str, rect: [i64; 4], children: Vec<AxNode>) -> AxNode {
    AxNode {
        role: role.into(),
        title: (!title.is_empty()).then(|| title.into()),
        enabled: true,
        owner: Some(APP),
        rect,
        children,
        ..Default::default()
    }
}

fn button(title: &str, rect: [i64; 4]) -> AxNode {
    node("button", title, rect, vec![])
}

fn field(title: &str, value: &str, rect: [i64; 4]) -> AxNode {
    AxNode {
        value: (!value.is_empty()).then(|| value.into()),
        ..node("field", title, rect, vec![])
    }
}

/// The `n` of the one element called `title` in the last table sent.
fn n_of(sent: &Sent, title: &str) -> u64 {
    let (_, d) = sent.iter().rfind(|(k, _)| k == "ax.elements").expect("no table");
    let all = d["elements"].as_array().expect("an unchanged table");
    let mut hit = all.iter().filter(|e| e["title"] == title);
    let n = hit.next().expect(title)["n"].as_u64().unwrap();
    assert!(hit.next().is_none(), "{title} twice");
    n
}

// --------------------------------------------------------- what input means

fn event(kind: UserEventKind, t: f64) -> UserEvent {
    UserEvent { kind, tag: 0, t }
}

#[test]
fn moving_the_mouse_to_watch_a_dry_run_does_not_cancel_it() {
    let run = |mode, kind| {
        let mut rig = Rig::new(mode, false);
        rig.capture();
        // A wait keeps the batch going.
        rig.run_on(1, "t1", &["wait 5000", "press a"]);
        let mut all = (0..5).map(|i| rig.c.on_user_event(event(kind, 1.0 + 0.01 * i as f64)).unwrap());
        all.find(|d| *d != Decision::Ignore).unwrap_or(Decision::Ignore)
    };
    use UserEventKind::*;
    assert_eq!(run(Mode::DryRun, MouseMove), Decision::Ignore);
    assert_eq!(
        run(Mode::Drive, MouseMove),
        Decision::Interrupt,
        "real input still yields"
    );
    let mut rig = Rig::new(Mode::DryRun, false);
    rig.capture();
    for kind in [MouseDown, Scroll, KeyDown { escape: false }, KeyDown { escape: true }] {
        rig.run_on(1, "t1", &["wait 5000", "press a"]);
        assert_eq!(rig.c.on_user_event(event(kind, 9.0)).unwrap(), Decision::Interrupt);
    }
}

#[test]
fn release_mouse_lets_go_of_the_button_that_is_held() {
    for (hold, up) in [
        ("hold mouse right", "mouse_up right"),
        ("hold mouse middle", "mouse_up middle"),
        ("hold mouse", "mouse_up left"),
    ] {
        let mut rig = Rig::new(Mode::Drive, false);
        rig.capture();
        assert_eq!(rig.run_on(1, "t1", &["move 9 9", hold, "release mouse"]), ["ok"; 3]);
        assert_eq!(rig.posted().last().unwrap(), up);
        assert!(rig.h.held.borrow().is_empty());
    }
    // A named button is that button.
    let mut rig = Rig::new(Mode::Drive, false);
    rig.capture();
    rig.run_on(1, "t1", &["hold mouse right", "release mouse left"]);
    assert_eq!(rig.h.held.borrow().names(), ["mouse_right"]);
}

#[test]
fn a_stop_returns_to_where_the_button_still_held_went_down() {
    let mut rig = Rig::new(Mode::Drive, false);
    rig.capture();
    let lines = [
        "move 10 10",
        "hold mouse",
        "move 200 200",
        "hold mouse right",
        "release mouse left",
        "move 400 300",
    ];
    assert_eq!(rig.run_on(1, "t1", &lines), ["ok"; 6]);
    let down = rig.h.posted.borrow()[2].1.clone();
    assert!(matches!(down, PlannedEvent::MouseMove { .. }));
    rig.c.release_input();
    let posted = rig.posted();
    assert_eq!(posted[posted.len() - 2..], [down.to_string(), "mouse_up right".into()]);
}

// --------------------------------------------------- displays and freshness

#[test]
fn an_unplugged_monitor_pauses_the_run_until_it_is_back() {
    for during_grab in [false, true] {
        let mut rig = Rig::new(Mode::Drive, false);
        rig.capture();
        let gone = if during_grab {
            &rig.h.unplugs_during_grab
        } else {
            &rig.h.unplugged
        };
        *gone.borrow_mut() = true;
        assert!(!rig.c.capture_once().unwrap(), "no error: the run goes on");
        let sent = rig.sent();
        assert_eq!(sent[0].1["frames_held"], json!("the shared display is not connected"));
        assert!(!rig.c.capture_once().unwrap());
        assert!(rig.sent().is_empty(), "said once");
        *rig.h.unplugged.borrow_mut() = false;
        let sent = rig.capture();
        assert!(sent[0].1.get("frames_held").is_none(), "{sent:?}");
        assert_eq!(rig.run_on(2, "t1", &["click 200 200"]), ["ok"]);
    }
    // A display that never was there is a wrong choice, said at once.
    let mut rig = Rig::new(Mode::Drive, false);
    *rig.h.unplugged.borrow_mut() = true;
    assert_eq!(rig.c.capture_once(), Err("unknown display".into()));
}

#[test]
fn a_frame_drawn_before_an_input_does_not_pass_for_one_after_it() {
    let mut rig = Rig::new(Mode::Drive, false);
    let captured = |sent: Sent| sent[0].1["captured"].as_f64().unwrap();
    rig.capture();
    std::thread::sleep(Duration::from_millis(80));
    rig.run("click 200 200");
    let at = rig.c.results[0].at;
    *rig.h.age.borrow_mut() = Some(Duration::from_millis(60));
    let old = captured(rig.capture());
    assert!(old < at, "drawn before the click: {old} < {at}");
    *rig.h.age.borrow_mut() = None;
    assert!(captured(rig.capture()) > at);
    // An age longer than the session never goes below its start.
    *rig.h.age.borrow_mut() = Some(Duration::from_secs(3600));
    assert_eq!(captured(rig.capture()), 0.0);
}

#[test]
fn only_private_mode_lists_the_windows() {
    for private in [false, true] {
        let mut rig = Rig::new(Mode::Drive, private);
        rig.capture();
        rig.run("click 200 200");
        assert_eq!(*rig.h.window_reads.borrow() > 0, private);
    }
}

#[test]
fn a_list_the_read_cut_short_says_so_and_so_does_a_complete_one_after_it() {
    let mut rig = Rig::new(Mode::Background, true);
    *rig.h.tree.borrow_mut() = vec![button("Go", [0, 0, 40, 20])];
    let mut table = |cut| {
        *rig.h.ax_cut_short.borrow_mut() = cut;
        rig.capture().pop().unwrap().1
    };
    assert_eq!(table(true)["truncated"], json!(true));
    let whole = table(false);
    assert!(
        whole.get("truncated").is_none() && whole["elements"].is_array(),
        "{whole}"
    );
    assert_eq!(table(false)["unchanged"], json!(true));
}

// ------------------------------------------- an answer only in the last note

/// The notes the UI is handed for these brain events.
fn notes(events: &[(&str, Value)]) -> Vec<Option<String>> {
    let mut rig = Rig::new(Mode::DryRun, false);
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let out = seen.clone();
    rig.c.set_observer(Box::new(move |e| {
        if let UiEvent::Task { note, .. } = e {
            out.borrow_mut().push(note);
        }
    }));
    for (kind, data) in events {
        say(&mut rig.brain, kind, data.clone());
        rig.c.pump(T).unwrap();
    }
    drop(rig);
    seen.take()
}

fn task(id: u32, state: &str, notes: Value) -> (&'static str, Value) {
    (
        "task.updated",
        json!({"task_id": id, "state": state, "title": "t", "notes": notes}),
    )
}

#[test]
fn an_answer_that_was_only_noted_reaches_the_user_once() {
    let answer = || Some("It opens at 9.".to_string());
    let done = |id| task(id, "done", json!(["looked it up", "It opens at 9."]));
    let active = |id| task(id, "active", json!([]));
    let said = || ("say", json!({"text": "It opens at 9."}));
    assert_eq!(notes(&[active(1), done(1)]), [None, answer()]);
    assert_eq!(notes(&[active(1), done(1), done(1)]), [None, answer(), None], "once");
    assert_eq!(notes(&[active(1), said(), done(1)]), [None, None], "it was said");
    assert_eq!(
        notes(&[active(1), said(), done(1), active(2), done(2)]),
        [None, None, None, answer()],
        "what an earlier task said does not count"
    );
    assert_eq!(notes(&[done(7)]), [None], "never seen running");
    assert_eq!(
        notes(&[active(1), task(1, "stopped", json!(["Task failed: x"]))]),
        [None, None]
    );
    // No answer in them: an instant step's record, the bare word the brain
    // notes for an empty answer, a brain that sends none.
    for none in [json!(["instant: open"]), json!(["done"]), json!([" "]), json!([])] {
        assert_eq!(notes(&[active(1), task(1, "done", none)]), [None, None]);
    }
    let typed = notes(&[active(1), task(1, "done", json!(r#"wrote type "hunter2" there"#))]);
    assert!(!typed[1].as_deref().unwrap().contains("hunter2"), "{typed:?}");
    let old = ("task.updated", json!({"task_id": 1, "state": "done", "title": "t"}));
    assert_eq!(notes(&[active(1), old]), [None, None]);
}
