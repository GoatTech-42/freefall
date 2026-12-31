//! A whole client session against a scripted brain in memory, with the fake
//! OS backends. Nothing on this machine is captured or touched.

use std::time::{Duration, Instant};

use freefall_client_core::backend::{AxAction, Input};
use freefall_client_core::fakes::{self, FakeHandles};
use freefall_client_core::media;
use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::privacy::{self, AxNode, CaptureScope, TargetBinding, WindowInfo};
use freefall_client_core::protocol::*;
use freefall_client_core::safety::{ConfirmPolicy, Decision, UserEvent, UserEventKind};
use freefall_client_core::session::{KEEP_FRAMES, SECRET_KEEP_FRAMES};
use freefall_client_core::transport::{Incoming, MemTransport, Transport, mem_pair};
use freefall_client_core::{Client, ClientConfig};
use serde_json::{Value, json};

const APP: TargetBinding = TargetBinding {
    pid: 4242,
    start_time: 1,
};
const T: Duration = Duration::from_millis(200);

struct Brain(MemTransport);

impl Brain {
    fn say(&mut self, kind: &str, data: Value) {
        let env = json!({"type": kind, "id": "evt_b", "session": "s_1", "ts": 1.0, "data": data});
        self.0.send_text(env.to_string()).unwrap();
    }
    /// The next text event from the client (binary frames are returned as `media`).
    fn next(&mut self) -> (String, Value) {
        match self.0.recv(T).unwrap().expect("client sent nothing") {
            Incoming::Text(t) => {
                let v: Value = serde_json::from_str(&t).unwrap();
                (v["type"].as_str().unwrap().to_string(), v["data"].clone())
            }
            Incoming::Binary(b) => {
                let (kind, ts, seq, _) = media::decode(&b).unwrap();
                ("media".into(), json!({"kind": kind as u8, "ts": ts, "seq": seq}))
            }
            Incoming::Closed => panic!("closed"),
        }
    }
    fn expect(&mut self, kind: &str) -> Value {
        let (k, d) = self.next();
        assert_eq!(k, kind, "{d}");
        d
    }
    fn idle(&mut self) -> bool {
        self.0.recv(Duration::from_millis(20)).unwrap().is_none()
    }
    /// The next event within `wait`, decoded as [`Brain::next`] does.
    fn within(&mut self, wait: Duration) -> Option<(String, Value)> {
        Some(match self.0.recv(wait).unwrap()? {
            Incoming::Text(t) => {
                let v: Value = serde_json::from_str(&t).unwrap();
                (v["type"].as_str().unwrap().to_string(), v["data"].clone())
            }
            Incoming::Binary(b) => {
                let (kind, ts, seq, _) = media::decode(&b).unwrap();
                ("media".into(), json!({"kind": kind as u8, "ts": ts, "seq": seq}))
            }
            Incoming::Closed => panic!("closed"),
        })
    }
}

fn session(mode: Mode, private: bool) -> (Client<MemTransport>, Brain, FakeHandles) {
    session_with(mode, private, |_| {})
}

fn session_with(
    mode: Mode,
    private: bool,
    tweak: impl FnOnce(&mut ClientConfig),
) -> (Client<MemTransport>, Brain, FakeHandles) {
    let (client_end, brain_end) = mem_pair();
    let (backends, handles) = fakes::backends(private.then_some(APP));
    let mut cfg = ClientConfig::new("freefall-test/0.1");
    cfg.mode = mode;
    if private {
        cfg.scope = CaptureScope::Private {
            display: 1,
            binding: APP,
            name: "FixtureApp".into(),
        };
    }
    tweak(&mut cfg);
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    c.start(Duration::from_secs(1)).unwrap();
    let create = brain.expect("session.create");
    assert_eq!(create["mode"], json!(mode.as_str()));
    (c, brain, handles)
}

fn command(brain: &mut Brain, c: &mut Client<MemTransport>, cmds: Value) -> Vec<Value> {
    brain.say("computer.commands", json!({ "cmds": cmds }));
    c.pump(T).unwrap();
    brain.expect("computer.command.results")["results"]
        .as_array()
        .unwrap()
        .clone()
}

fn button(title: &str, rect: [i64; 4], enabled: bool) -> AxNode {
    AxNode {
        role: "button".into(),
        title: Some(title.into()),
        enabled,
        owner: Some(APP),
        rect,
        ..Default::default()
    }
}

#[test]
fn password_manager_windows_are_hidden_from_every_frame_unless_turned_off() {
    // A 1Password-like window over the FixtureApp window, and one off the display.
    let vault = [200.0, 150.0, 300.0, 200.0];
    for private in [false, true] {
        let (mut c, mut brain, h) = session(Mode::DryRun, private);
        h.password_managers
            .borrow_mut()
            .extend([vault, [5000.0, 0.0, 10.0, 10.0]]);
        assert!(c.capture_once().unwrap());
        brain.expect("media");
        assert_eq!(h.plans.borrow().last().unwrap().hide, vec![vault], "private={private}");
        let target = if private { Some(APP.pid) } else { None };
        assert_eq!(h.plans.borrow().last().unwrap().target_pid, target, "private={private}");
        assert_eq!(
            *h.password_manager_targets.borrow(),
            vec![target, target],
            "the session and the after-grab read use the plan's target, private={private}"
        );
    }
    let (mut c, mut brain, h) = session_with(Mode::DryRun, false, |cfg| cfg.hide_password_managers = false);
    h.password_managers.borrow_mut().push(vault);
    h.opens_during_grab.borrow_mut().push([0.0, 0.0, 50.0, 50.0]);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    assert!(h.plans.borrow().last().unwrap().hide.is_empty());
    assert!(
        h.hidden.borrow().last().unwrap().is_empty(),
        "turned off: nothing read after the grab either"
    );
}

#[test]
fn a_password_manager_that_opens_during_the_grab_is_hidden_too() {
    // The list is read before the grab and again after it: a window that
    // came up in between is blacked out in this frame, not the next one.
    let (vault, prompt) = ([200.0, 150.0, 300.0, 200.0], [600.0, 100.0, 200.0, 120.0]);
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    h.password_managers.borrow_mut().push(vault);
    h.opens_during_grab.borrow_mut().push(prompt);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    assert_eq!(h.plans.borrow().last().unwrap().hide, vec![vault]);
    assert_eq!(*h.hidden.borrow().last().unwrap(), vec![vault, vault, prompt]);
}

#[test]
fn what_a_grab_has_to_say_is_in_the_log_before_why_it_failed() {
    let (mut c, _brain, h) = session(Mode::DryRun, false);
    h.notes.borrow_mut().push("password fields: a note".into());
    *h.grab_fail.borrow_mut() = Some("capture: reset".into());
    assert!(!c.capture_once().unwrap());
    assert!(!c.capture_once().unwrap());
    let said: Vec<&str> = c.log.iter().map(String::as_str).collect();
    // Once, and never last: a run that ends shows the last line as its reason.
    assert_eq!(
        said,
        [
            "password fields: a note",
            "no frame: capture: reset",
            "no frame: capture: reset"
        ]
    );
}

#[test]
fn frames_say_they_were_captured_after_the_inputs_before_them() {
    // The brain's settle counts a frame captured after a command's `at` as
    // showing that command, even when the frame beats the acknowledgement.
    let (mut c, mut brain, _h) = session(Mode::DryRun, false);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    let first = brain.expect("media.frame.meta")["captured"].as_f64().unwrap();
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c1", "line": "click 640 360", "frame_seq": 1, "mode": "dry-run"}]),
    );
    let at = r[0]["at"].as_f64().unwrap();
    assert!(first <= at);
    std::thread::sleep(Duration::from_millis(2));
    assert!(c.capture_once().unwrap());
    let ts = brain.expect("media")["ts"].as_f64().unwrap();
    let captured = brain.expect("media.frame.meta")["captured"].as_f64().unwrap();
    assert!(at < captured && captured <= ts, "{at} < {captured} <= {ts}");
}
#[test]
fn keyboard_and_text_commands_do_not_require_a_frame_mapping() {
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "type", "line": "type \"abc\"", "frame_seq": 9999, "mode": "dry-run"},
            {"cmd_id": "press", "line": "press win", "frame_seq": 9999, "mode": "dry-run"},
            {"cmd_id": "hold", "line": "hold shift", "frame_seq": 9999, "mode": "dry-run"},
            {"cmd_id": "release", "line": "release shift", "frame_seq": 9999, "mode": "dry-run"},
            {"cmd_id": "click", "line": "click 10 20", "frame_seq": 9999, "mode": "dry-run"}
        ]),
    );
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    assert_eq!(r[0]["observed"]["planned"], json!(["unicode 3 chars"]));
    assert_eq!(r[1]["ok"], json!(true), "{r:?}");
    assert_eq!(r[1]["observed"]["planned"], json!(["key_down cmd", "key_up cmd"]));
    assert_eq!(r[2]["ok"], json!(true), "{r:?}");
    assert_eq!(r[2]["observed"]["planned"], json!(["key_down shift"]));
    assert_eq!(r[3]["ok"], json!(true), "{r:?}");
    assert_eq!(r[3]["observed"]["planned"], json!(["key_up shift"]));
    let pointer = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "click", "line": "click 10 20", "frame_seq": 9999, "mode": "dry-run"}]),
    );
    assert_eq!(pointer[0]["error"], json!("no_frame_mapping"));
    assert!(h.posted.borrow().is_empty(), "dry-run never posts input");
}

#[test]
fn commands_inherit_the_batch_frame_unless_they_name_their_own() {
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    assert!(c.capture_once().unwrap());
    assert_eq!(brain.expect("media")["seq"], 1);
    brain.expect(ev::FRAME_META);
    let mut send = |batch| {
        brain.say(ev::COMMANDS, batch);
        c.pump(T).unwrap();
        brain.expect(ev::COMMAND_RESULTS)["results"].take()
    };

    let results = send(json!({"frame_seq": 1, "cmds": [
        {"cmd_id": "batch", "line": "click 10 20"},
        {"cmd_id": "legacy", "line": "click 10 20", "seq": 99},
        {"cmd_id": "own", "line": "click 10 20", "frame_seq": 0, "seq": 1}
    ]}));
    assert_eq!(results[0]["ok"], true, "{results}");
    assert_eq!(results[0]["observed"]["planned"][0], "mouse_move 10.5 20.5");
    assert_eq!(results[1]["ok"], true);
    assert_eq!(results[2]["error"], "no_frame_mapping");

    let results = send(json!({"frame_seq": 99, "cmds": [
        {"cmd_id": "override", "line": "click 10 20", "frame_seq": 1},
        {"cmd_id": "unavailable", "line": "click 10 20", "seq": 1}
    ]}));
    assert_eq!(results[0]["ok"], true);
    assert_eq!(results[1]["error"], "no_frame_mapping");

    let results = send(json!({"cmds": [
        {"cmd_id": "legacy", "line": "click 10 20", "seq": 1},
        {"cmd_id": "missing", "line": "click 10 20"}
    ]}));
    assert_eq!(results[0]["ok"], true);
    assert_eq!(results[1]["error"], "no_frame_mapping");
    assert!(h.posted.borrow().is_empty());
}

#[test]
fn full_screen_dry_run_plans_and_posts_nothing() {
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    assert!(c.capture_once().unwrap());
    assert_eq!(brain.expect("media")["seq"], json!(1));
    let meta = brain.expect("media.frame.meta");
    assert_eq!((meta["width"].clone(), meta.get("region")), (json!(1280), None));
    assert!(brain.idle(), "no element table without a bound target");
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "click 640 360", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c2", "line": "type \"hello\"", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c3", "line": "say \"hi\"", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c4", "line": "click 640 360", "frame_seq": 99, "mode": "dry-run"},
            {"cmd_id": "c5", "line": "click 640 360", "frame_seq": 1, "mode": "drive"},
            {"cmd_id": "c6", "line": "press #1", "frame_seq": 1, "mode": "dry-run", "element": {"table": "t1", "n": 1}},
        ]),
    );
    assert_eq!(r[0]["observed"]["via"], json!("dry-run"));
    assert_eq!(
        r[0]["observed"]["planned"],
        json!(["mouse_move 640.5 360.5", "mouse_down left", "mouse_up left"])
    );
    assert_eq!(r[1]["observed"]["planned"], json!(["unicode 5 chars"]));
    assert_eq!(r[2]["observed"]["via"], json!("noop"));
    assert_eq!(r[3]["error"], json!("no_frame_mapping"));
    assert!(r[4]["error"].as_str().unwrap().starts_with("bad_command: mode drive"));
    assert_eq!(r[5]["error"], json!("no_target_app"));
    assert!(h.posted.borrow().is_empty(), "dry-run never posts");
    assert!(h.ax_reads.borrow().is_empty(), "no app is read without a target");
}

#[test]
fn confirmations_are_denied_and_queries_never_read_other_apps() {
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    assert_eq!(c.cfg.confirm, ConfirmPolicy::Deny);
    brain.say(
        "confirm.request",
        json!({"confirm_id": "k1", "cmd_id": "c1", "summary": "press return (send)", "countdown_s": 60}),
    );
    c.pump(T).unwrap();
    assert_eq!(
        brain.expect("confirm.reply"),
        json!({"confirm_id": "k1", "approved": false})
    );
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    brain.say("ax.query", json!({"query_id": "q1"}));
    c.pump(T).unwrap();
    assert_eq!(
        brain.expect("ax.result"),
        json!({"query_id": "q1", "app": null, "elements": []})
    );
    assert!(h.ax_reads.borrow().is_empty());
}

#[test]
fn private_query_maps_target_windows_from_the_last_frame() {
    let (mut c, mut brain, h) = session(Mode::DryRun, true);
    brain.say("ax.query", json!({"query_id": "before"}));
    c.pump(T).unwrap();
    assert_eq!(
        brain.expect("ax.result"),
        json!({"query_id": "before", "app": "FixtureApp", "elements": []})
    );

    let visible = |owner, rect| WindowInfo {
        owner,
        rect,
        on_screen: true,
    };
    *h.windows.borrow_mut() = vec![
        visible(APP, [-20.0, 100.0, 120.0, 50.0]),
        visible(APP, [552.0, 230.0, 80.0, 54.0]),
        visible(TargetBinding { pid: 7, start_time: 1 }, [200.0, 120.0, 80.0, 80.0]),
        visible(TargetBinding { start_time: 2, ..APP }, [320.0, 120.0, 80.0, 80.0]),
    ];
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    let meta = brain.expect("media.frame.meta");
    assert_eq!(meta["windows"], 2);
    assert_eq!(meta["region"], json!([0.0, 92.0, 640.0, 200.0]));
    brain.expect("ax.elements");

    // A refused capture and a subsequent move cannot change the frame already sent.
    h.windows.borrow_mut().clear();
    assert!(!c.capture_once().unwrap());
    assert!(brain.expect("client.state")["frames_held"].is_string());
    *h.windows.borrow_mut() = vec![visible(APP, [100.0, 100.0, 800.0, 500.0])];
    brain.say("ax.query", json!({"query_id": "q1", "app": "Other"}));
    c.pump(T).unwrap();
    let res = brain.expect("ax.result");
    assert_eq!(res["frame"], json!([1280, 800]));
    assert_eq!(res["windows"], json!([[0, 32, 200, 200], [1104, 552, 160, 216]]));

    assert!(c.capture_once().unwrap());
    assert!(brain.expect("client.state").get("frames_held").is_none());
    brain.expect("media");
    brain.expect("media.frame.meta");
    assert_eq!(brain.expect("ax.elements")["unchanged"], true);
    brain.say("ax.query", json!({"query_id": "q2"}));
    c.pump(T).unwrap();
    assert_eq!(brain.expect("ax.result")["windows"], json!([[12, 12, 1255, 776]]));
}

#[test]
fn private_background_session_acts_on_the_target_without_the_pointer() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    h.tree.borrow_mut().extend([
        button("Search", [600, 300, 80, 30], true),
        button("Later", [100, 100, 80, 30], false),
    ]);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    let meta = brain.expect("media.frame.meta");
    assert_eq!(meta["region"], json!([92.0, 92.0, 816.0, 516.0]));
    assert_eq!(meta["windows"], json!(1));
    let table = brain.expect("ax.elements");
    assert_eq!(table["table"], json!("t1"));
    assert_eq!(table["elements"][0]["title"], json!("Search"));
    assert_eq!(table["elements"][1]["enabled"], json!(false));
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    assert_eq!(brain.expect("ax.elements")["unchanged"], json!(true));

    let el = |n| json!({"table": "t1", "n": n});
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "press #1", "frame_seq": 2, "mode": "background", "element": el(1)},
            {"cmd_id": "c2", "line": "type #1 \"Jev\"", "frame_seq": 2, "mode": "background", "element": el(1)},
            {"cmd_id": "c3", "line": "press #2", "frame_seq": 2, "mode": "background", "element": el(2)},
            {"cmd_id": "c4", "line": "press #1", "frame_seq": 2, "mode": "background", "element": {"table": "t9", "n": 1}},
            {"cmd_id": "c5", "line": "click 10 10", "frame_seq": 2, "mode": "background"},
        ]),
    );
    assert_eq!(r[0]["observed"]["via"], json!("ax-press"));
    assert_eq!(r[1]["observed"]["via"], json!("ax-insert"));
    assert_eq!(r[2]["error"], json!("element_disabled"));
    assert_eq!(r[3]["error"], json!("stale_target"));
    assert_eq!(r[4]["observed"]["via"], json!("pid-events"));
    assert_eq!(h.acted.borrow().len(), 2);
    assert!(h.posted.borrow().iter().all(|(m, _)| *m == Mode::Background));

    // The element moved: the old table no longer holds.
    h.tree.borrow_mut()[0].rect = [10, 10, 80, 30];
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c6", "line": "press #1", "frame_seq": 2, "mode": "background", "element": el(1)}]),
    );
    assert_eq!(r[0]["error"], json!("stale_target"));
    // Queries answer with the target's elements only.
    brain.say("ax.query", json!({"query_id": "q1"}));
    c.pump(T).unwrap();
    let res = brain.expect("ax.result");
    assert_eq!(res["app"], json!("FixtureApp"));
    assert_eq!(res["elements"].as_array().unwrap().len(), 2);
    assert!(h.ax_reads.borrow().iter().all(|b| *b == APP));
}

#[test]
fn background_refuses_focus_stealing_element_lines_and_says_why() {
    // #747: in Background mode a focus line, or a press on a text field (which
    // focuses it), would pull the target to the front. The client refuses it
    // before the backend is called, and the refusal goes back to the brain as
    // a failed result with a reason, never dropped.
    let (mut c, mut brain, h) = session(Mode::Background, true);
    let field = AxNode {
        role: "field".into(),
        title: Some("Name".into()),
        enabled: true,
        owner: Some(APP),
        rect: [300, 400, 200, 30],
        ..Default::default()
    };
    h.tree
        .borrow_mut()
        .extend([button("Search", [600, 300, 80, 30], true), field]);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    let table = brain.expect("ax.elements");
    assert_eq!(table["elements"][0]["title"], json!("Search"));
    assert_eq!(table["elements"][1]["role"], json!("field"));

    let el = |n| json!({"table": "t1", "n": n});
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "focus #1", "frame_seq": 1, "mode": "background", "element": el(1)},
            {"cmd_id": "c2", "line": "press #2", "frame_seq": 1, "mode": "background", "element": el(2)},
            {"cmd_id": "c3", "line": "focus #2", "frame_seq": 1, "mode": "background", "element": el(2)},
            {"cmd_id": "c4", "line": "press #1", "frame_seq": 1, "mode": "background", "element": el(1)},
            {"cmd_id": "c5", "line": "type #2 \"Ada\"", "frame_seq": 1, "mode": "background", "element": el(2)},
        ]),
    );
    assert_eq!(r.len(), 5, "every line gets a result: {r:?}");
    for (i, id) in ["c1", "c2", "c3"].iter().enumerate() {
        assert_eq!(r[i]["cmd_id"], json!(id));
        assert_eq!(r[i]["ok"], json!(false), "{id} is refused: {}", r[i]);
        let why = r[i]["error"].as_str().expect("a refusal carries its reason");
        assert!(why.starts_with("background_focus: "), "{why}");
        assert!(why.contains("Drive mode"), "the reason says what to do instead: {why}");
    }
    // Pressing a button and typing into a field still run in Background.
    assert_eq!(r[3]["observed"]["via"], json!("ax-press"));
    assert_eq!(r[4]["observed"]["via"], json!("ax-insert"));
    let acted = h.acted.borrow();
    assert_eq!(acted.len(), 2, "the refused lines never reached the backend: {acted:?}");
    assert!(acted.iter().all(|(_, a)| *a != AxAction::Focus));
}

#[test]
fn private_capture_stops_for_good_when_the_pid_is_reused() {
    let (mut c, mut brain, h) = session(Mode::DryRun, true);
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    h.alive.borrow_mut().insert(APP.pid, 999); // same pid, another process
    assert!(!c.capture_once().unwrap());
    h.alive.borrow_mut().insert(APP.pid, APP.start_time);
    assert!(!c.capture_once().unwrap(), "latched");
    assert!(brain.idle(), "nothing sent after the guard tripped");
    assert_eq!(*h.grabs.borrow(), 2);
    assert!(c.log.iter().any(|l| l.contains("pid was reused")));
}

#[test]
fn escape_twice_nacks_and_stops_every_later_command() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    let esc = |t| UserEvent {
        kind: UserEventKind::KeyDown { escape: true },
        tag: 0,
        t,
    };
    assert_eq!(c.on_user_event(esc(1.0)).unwrap(), Decision::Ignore);
    assert_eq!(c.on_user_event(esc(1.4)).unwrap(), Decision::KillAll);
    assert_eq!(
        brain.expect("computer.input.nack"),
        json!({"scope": "escape", "cmd_ids": [], "released": []})
    );
    assert!(c.stopped());
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c1", "line": "click 10 10", "frame_seq": 1, "mode": "background"}]),
    );
    assert_eq!(r[0]["ok"], json!(false));
    assert!(h.posted.borrow().is_empty());
    assert!(!c.capture_once().unwrap());
}

#[test]
fn guide_mode_refuses_every_acting_command_and_posts_nothing() {
    let (mut c, mut brain, h) = session(Mode::Guide, true);
    h.tree.borrow_mut().push(button("Search", [600, 300, 80, 30], true));
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    let el = json!({"table": "t1", "n": 1});
    // A brain (buggy or compromised) sending acting lines in guide: every one refused here.
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "click 10 10", "frame_seq": 1, "mode": "guide"},
            {"cmd_id": "c2", "line": "press return", "frame_seq": 1},
            {"cmd_id": "c3", "line": "type \"hi\"", "frame_seq": 1, "mode": "guide"},
            {"cmd_id": "c4", "line": "press #1", "frame_seq": 1, "mode": "guide", "element": el},
            {"cmd_id": "c5", "line": "focus #1", "frame_seq": 1, "mode": "guide", "element": el},
            {"cmd_id": "c6", "line": "scroll 10 10 0 3", "frame_seq": 1, "mode": "guide"},
            {"cmd_id": "c7", "line": "say \"It is the blue button\"", "frame_seq": 1, "mode": "guide"},
        ]),
    );
    for res in &r[..6] {
        assert_eq!(res["ok"], json!(false), "{res}");
        assert_eq!(res["error"], json!("bad_command: guide mode never acts"), "{res}");
    }
    assert_eq!(r[6]["observed"]["via"], json!("noop"), "say is not input");
    assert!(h.posted.borrow().is_empty(), "nothing posted in guide");
    assert!(h.acted.borrow().is_empty(), "no accessibility action in guide");
}

#[test]
fn windows_private_session_announces_the_selected_display_before_the_first_frame() {
    use freefall_client_core::backend::{Capture, Frame};
    use freefall_client_core::privacy::{CapturePlan, WindowInfo};

    struct Screens(fakes::FakeCapture);

    impl Capture for Screens {
        fn displays(&self) -> Vec<DisplayInfo> {
            let screen = |id, origin| DisplayInfo {
                id,
                origin,
                ..self.0.display.clone()
            };
            vec![
                screen(1, [0.0, 0.0]),
                screen(3, [1280.0, 0.0]),
                screen(7, [-1280.0, -200.0]),
            ]
        }
        fn display_bounds(&self, display: u32) -> Option<[f64; 4]> {
            let d = self.displays().into_iter().find(|d| d.id == display)?;
            Some([d.origin[0], d.origin[1], d.width_pt, d.height_pt])
        }
        fn windows(&self) -> Vec<WindowInfo> {
            vec![WindowInfo {
                owner: APP,
                rect: [-1280.0, -200.0, 1280.0, 800.0],
                on_screen: true,
            }]
        }
        fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String> {
            self.0.grab(display, plan)
        }
    }

    let (client_end, brain_end) = mem_pair();
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "test"}));
    let (mut backends, h) = fakes::backends(Some(APP));
    backends.capture = Box::new(Screens(fakes::FakeCapture {
        owner: Some(APP),
        ..Default::default()
    }));
    let mut cfg = ClientConfig::new("freefall-windows/0.1");
    cfg.scope = CaptureScope::Private {
        display: 7,
        binding: APP,
        name: "FixtureApp".into(),
    };
    let mut c = Client::new(cfg, client_end, backends);
    c.start(T).unwrap();
    let create: SessionCreate = serde_json::from_value(brain.expect("session.create")).unwrap();
    assert_eq!(create.displays.iter().map(|d| d.id).collect::<Vec<_>>(), [7, 1, 3]);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    let meta = brain.expect("media.frame.meta");
    assert_eq!(meta["display"], 7);
    assert_eq!(meta["region"], json!([-1280.0, -200.0, 1280.0, 800.0]));
    brain.expect("ax.elements");
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "p", "line": "click 10 10", "frame_seq": 1, "mode": "dry-run"}]),
    );
    assert_eq!(r[0]["observed"]["planned"][0], "mouse_move -1269.5 -189.5");
    assert!(h.posted.borrow().is_empty());
}

#[test]
fn each_capture_cycle_reads_the_live_display_layout() {
    // Public #748: a monitor moved after startup. The session refreshes the
    // layout before it reads bounds, so the frame's region follows the
    // monitor instead of the startup coordinates (Private mode found no
    // target window there before).
    use freefall_client_core::backend::{Capture, Frame};
    use freefall_client_core::privacy::{CapturePlan, WindowInfo};
    use std::cell::Cell;
    use std::rc::Rc;

    struct Moving {
        inner: fakes::FakeCapture,
        /// Where the OS has the monitor now; `live` catches up on refresh.
        os: Rc<Cell<[f64; 2]>>,
        live: [f64; 2],
    }

    impl Capture for Moving {
        fn refresh(&mut self) {
            self.live = self.os.get();
        }
        fn displays(&self) -> Vec<DisplayInfo> {
            vec![DisplayInfo {
                origin: self.live,
                ..self.inner.display.clone()
            }]
        }
        fn display_bounds(&self, _display: u32) -> Option<[f64; 4]> {
            let d = &self.inner.display;
            Some([self.live[0], self.live[1], d.width_pt, d.height_pt])
        }
        fn windows(&self) -> Vec<WindowInfo> {
            // Windows are always read live, as on Windows.
            let o = self.os.get();
            vec![WindowInfo {
                owner: APP,
                rect: [o[0] + 10.0, o[1] + 10.0, 400.0, 300.0],
                on_screen: true,
            }]
        }
        fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String> {
            self.inner.grab(display, plan)
        }
    }

    let os = Rc::new(Cell::new([0.0, 0.0]));
    let (client_end, brain_end) = mem_pair();
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "test"}));
    let (mut backends, _h) = fakes::backends(Some(APP));
    backends.capture = Box::new(Moving {
        inner: fakes::FakeCapture {
            owner: Some(APP),
            ..Default::default()
        },
        os: os.clone(),
        live: [0.0, 0.0],
    });
    let mut cfg = ClientConfig::new("freefall-windows/0.1");
    cfg.scope = CaptureScope::Private {
        display: 1,
        binding: APP,
        name: "FixtureApp".into(),
    };
    let mut c = Client::new(cfg, client_end, backends);
    c.start(T).unwrap();
    brain.expect("session.create");
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    assert_eq!(
        brain.expect("media.frame.meta")["region"],
        json!([2.0, 2.0, 416.0, 316.0])
    );
    brain.expect("ax.elements");

    // The user moves the monitor 1280 points right and 200 down. The
    // window keeps its place on it; the region (8 points of padding)
    // follows.
    os.set([1280.0, 200.0]);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    assert_eq!(
        brain.expect("media.frame.meta")["region"],
        json!([1282.0, 202.0, 416.0, 316.0])
    );
}

#[test]
fn session_create_carries_the_platform() {
    let (client_end, brain_end) = mem_pair();
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(
        ClientConfig::new("freefall-windows/0.1"),
        client_end,
        fakes::backends(None).0,
    );
    c.start(Duration::from_secs(1)).unwrap();
    assert_eq!(brain.expect("session.create")["platform"], json!("windows"));
    let (_, mut brain2) = {
        let (client_end, brain_end) = mem_pair();
        let mut b = Brain(brain_end);
        b.say("session.created", json!({"session": "s_2", "brain": "freefall/0.2"}));
        let mut c = Client::new(
            ClientConfig::new("freefall-test/0.1"),
            client_end,
            fakes::backends(None).0,
        );
        c.start(Duration::from_secs(1)).unwrap();
        (c, b)
    };
    assert_eq!(
        brain2.expect("session.create").get("platform"),
        None,
        "absent means macos"
    );
}

fn drive_session() -> (Client<MemTransport>, Brain, FakeHandles) {
    let (client_end, brain_end) = mem_pair();
    let (backends, handles) = fakes::backends(None);
    let mut cfg = ClientConfig::new("freefall-test/0.1");
    cfg.mode = Mode::Drive;
    cfg.drive_consent = true;
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    c.start(Duration::from_secs(1)).unwrap();
    brain.expect("session.create");
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    (c, brain, handles)
}

fn cmd(id: &str, line: &str) -> Value {
    json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "drive"})
}

/// A monitor that hands out one batch of user events per poll, in order.
fn monitor(polls: Vec<Vec<UserEvent>>) -> Box<dyn FnMut() -> Vec<UserEvent>> {
    let mut polls = polls.into_iter();
    Box::new(move || polls.next().unwrap_or_default())
}

const CLICK: UserEvent = UserEvent {
    kind: UserEventKind::MouseDown,
    tag: 0,
    t: 1.0,
};

fn esc(t: f64) -> UserEvent {
    UserEvent {
        kind: UserEventKind::KeyDown { escape: true },
        tag: 0,
        t,
    }
}

#[test]
fn full_screen_drive_asks_only_for_a_field_that_may_be_a_password() {
    let (mut c, mut brain, h) = drive_session();
    let r = command(&mut brain, &mut c, json!([cmd("c1", "type \"hello\"")]));
    assert_eq!(r[0]["error"], json!("secure_field"), "{r:?}");
    assert!(h.posted.borrow().is_empty());

    *h.plain_focus.borrow_mut() = true;
    let r = command(&mut brain, &mut c, json!([cmd("c2", "type \"hello\"")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    assert!(!h.posted.borrow().is_empty());
}

#[test]
fn escape_twice_releases_what_the_agent_holds() {
    let (mut c, mut brain, h) = drive_session();
    let r = command(
        &mut brain,
        &mut c,
        json!([cmd("c1", "hold control"), cmd("c2", "hold mouse")]),
    );
    assert!(r.iter().all(|r| r["ok"] == json!(true)), "{r:?}");
    assert_eq!(h.held.borrow().names(), ["control", "mouse_left"]);
    c.on_user_event(esc(1.0)).unwrap();
    // The first Esc while the agent holds keys is already a takeover: it lets go.
    let first = brain.expect("computer.input.nack");
    assert_eq!(first["scope"], json!("user-input"));
    assert_eq!(first["released"], json!(["control", "mouse_left"]));
    assert_eq!(c.on_user_event(esc(1.3)).unwrap(), Decision::KillAll);
    assert_eq!(brain.expect("computer.input.nack")["scope"], json!("escape"));
    assert!(h.held.borrow().is_empty());
    let posted = h.posted.borrow();
    let tail: Vec<String> = posted.iter().rev().take(2).map(|(_, e)| e.to_string()).collect();
    assert_eq!(
        tail,
        ["key_up control", "mouse_up left"],
        "button up, then the key, actually posted"
    );
}

#[test]
fn a_stop_mid_drag_lets_go_where_the_button_went_down() {
    // Esc twice, a takeover or exit while the agent drags: letting go over
    // whatever the pointer was dragged onto would fire it.
    let lines = ["move 10 72", "hold mouse", "move 640 360"];
    for stop in ["esc", "exit"] {
        let (mut c, mut brain, h) = drive_session();
        let batch: Vec<Value> = lines
            .iter()
            .enumerate()
            .map(|(i, l)| cmd(&format!("c{i}"), l))
            .collect();
        let r = command(&mut brain, &mut c, json!(batch));
        assert!(r.iter().all(|r| r["ok"] == json!(true)), "{r:?}");
        let down = h.posted.borrow()[0].1.to_string(); // the move before the button went down
        if stop == "esc" {
            c.on_user_event(esc(1.0)).unwrap();
        } else {
            drop(c);
        }
        let posted = h.posted.borrow();
        let tail: Vec<String> = posted.iter().rev().take(2).rev().map(|(_, e)| e.to_string()).collect();
        assert_eq!(tail, [down.as_str(), "mouse_up left"], "{stop}");
        assert!(h.held.borrow().is_empty());
    }
    // The brain's own `release all` ends the drag where the pointer is.
    let (mut c, mut brain, h) = drive_session();
    let mut batch: Vec<Value> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| cmd(&format!("c{i}"), l))
        .collect();
    batch.push(cmd("c9", "release all"));
    command(&mut brain, &mut c, json!(batch));
    let posted: Vec<String> = h.posted.borrow().iter().map(|(_, e)| e.to_string()).collect();
    assert_eq!(posted.len(), 4, "{posted:?}"); // no move back
    assert_eq!(posted[3], "mouse_up left");
}

#[test]
fn takeover_fires_while_a_batch_runs_and_the_rest_never_runs() {
    let (mut c, mut brain, h) = drive_session();
    // Nothing before c1; the user clicks before c2.
    c.set_user_monitor(monitor(vec![vec![], vec![CLICK]]));
    brain.say(
        "computer.commands",
        json!({"cmds": [cmd("c1", "hold shift"), cmd("c2", "press a"), cmd("c3", "press b")]}),
    );
    c.pump(T).unwrap();
    let nack = brain.expect("computer.input.nack");
    assert_eq!(
        nack,
        json!({"scope": "user-input", "cmd_ids": ["c2", "c3"], "released": ["shift"]})
    );
    let results = brain.expect("computer.command.results")["results"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(results[0]["ok"], json!(true));
    for r in &results[1..] {
        assert_eq!(r["error"], json!("bad_command: interrupted by the user"));
    }
    let keys: Vec<String> = h.posted.borrow().iter().map(|(_, e)| e.to_string()).collect();
    assert_eq!(
        keys,
        ["key_down shift", "key_up shift"],
        "c2 and c3 never posted, shift let go"
    );
}

#[test]
fn escape_twice_mid_batch_stops_before_the_next_command_in_any_mode() {
    // Background: takeover is off, Esc twice still stops the batch at once.
    let (mut c, mut brain, h) = session(Mode::Background, true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    let posted = h.posted.clone();
    c.set_user_monitor(esc_after(move || posted.borrow().len() == 3)); // once c1 clicked
    let bg = |id: &str, n: u32| json!({"cmd_id": id, "line": format!("click {n} {n}"), "frame_seq": 1, "mode": "background"});
    brain.say(
        "computer.commands",
        json!({"cmds": [bg("c1", 10), bg("c2", 20), bg("c3", 30)]}),
    );
    c.pump(T).unwrap();
    assert_eq!(
        brain.expect("computer.input.nack"),
        json!({"scope": "escape", "cmd_ids": ["c2", "c3"], "released": []})
    );
    let results = brain.expect("computer.command.results")["results"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(
        results.iter().map(|r| r["ok"].as_bool().unwrap()).collect::<Vec<_>>(),
        [true, false, false]
    );
    assert!(c.stopped());
    assert_eq!(h.posted.borrow().len(), 3, "only c1's move, down and up");
    // Every later batch is refused.
    let r = command(&mut brain, &mut c, json!([bg("c4", 40)]));
    assert_eq!(r[0]["error"], json!("bad_command: stopped by the user"));
    assert_eq!(h.posted.borrow().len(), 3);
}

#[test]
fn the_runner_loop_sees_takeover_while_the_agent_holds_a_key() {
    // Between brain messages nothing is in flight; a held key still makes the agent busy.
    let (mut c, mut brain, h) = drive_session();
    command(&mut brain, &mut c, json!([cmd("c1", "hold control")]));
    c.set_user_monitor(monitor(vec![vec![CLICK]]));
    assert_eq!(c.poll_user().unwrap(), Decision::Interrupt);
    assert_eq!(brain.expect("computer.input.nack")["released"], json!(["control"]));
    assert!(h.held.borrow().is_empty());
    // Nothing held, nothing in flight: a click is the user's own business.
    c.set_user_monitor(monitor(vec![vec![CLICK]]));
    assert_eq!(c.poll_user().unwrap(), Decision::Ignore);
}

#[test]
fn background_mode_never_takes_over_but_esc_twice_still_stops() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    c.set_user_monitor(monitor(vec![vec![], vec![CLICK], vec![CLICK]]));
    let bg = |id: &str, line: &str| json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "background"});
    let r = command(
        &mut brain,
        &mut c,
        json!([bg("c1", "click 10 10"), bg("c2", "click 20 20")]),
    );
    assert!(
        r.iter().all(|r| r["ok"] == json!(true)),
        "the user keeps working elsewhere: {r:?}"
    );
    assert_eq!(h.posted.borrow().len(), 6);
    c.set_user_monitor(monitor(vec![vec![esc(2.0), esc(2.2)]]));
    assert_eq!(c.poll_user().unwrap(), Decision::KillAll);
    assert!(c.stopped());
}

#[test]
fn a_failed_post_releases_and_so_do_release_all_and_exit() {
    let (mut c, mut brain, h) = drive_session();
    // Windows cuts the post short after the first event of `press control+c`.
    *h.fail_after.borrow_mut() = Some(1);
    let r = command(&mut brain, &mut c, json!([cmd("c1", "press control+c")]));
    assert_eq!(r[0]["ok"], json!(false));
    assert!(h.held.borrow().is_empty(), "control was let go");
    assert!(
        h.released.borrow().contains(&vec!["control".to_string()]),
        "{:?}",
        h.released.borrow()
    );
    assert_eq!(h.posted.borrow().last().unwrap().1.to_string(), "key_up control");
    // `release all` lets go of everything.
    command(&mut brain, &mut c, json!([cmd("c2", "hold shift")]));
    let r = command(&mut brain, &mut c, json!([cmd("c3", "release all")]));
    assert_eq!(r[0]["observed"]["released"], json!(["shift"]));
    // Exit (or an error unwinding the client) lets go too.
    command(&mut brain, &mut c, json!([cmd("c4", "hold option")]));
    drop(c);
    assert_eq!(h.released.borrow().last().unwrap(), &vec!["option".to_string()]);
    assert!(h.held.borrow().is_empty());
}

#[test]
fn open_is_planned_in_dry_run_and_never_leaves_the_target() {
    let open = |name: &str, mode: &str| json!([{"cmd_id": "c1", "line": format!("open \"{name}\""), "frame_seq": 1, "mode": mode}]);
    let (mut c, mut brain, _) = session(Mode::DryRun, false);
    let r = command(&mut brain, &mut c, open("Notepad", "dry-run"));
    assert_eq!(r[0]["observed"], json!({"via": "dry-run", "planned": ["open"]}));
    let (mut c, mut brain, h) = session(Mode::Background, true);
    let r = command(&mut brain, &mut c, open("Notepad", "background"));
    assert_eq!(r[0]["error"], json!("off_target_app"));
    // The shared app itself is open while its bound process runs (real-set run:
    // the refusal sent the planner around an app that was already there).
    let r = command(&mut brain, &mut c, open("fixtureapp.exe", "background"));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    assert_eq!(r[0]["observed"], json!({"via": "already-open"}));
    // Once it exits, the open says so instead.
    h.alive.borrow_mut().clear();
    let r = command(&mut brain, &mut c, open("FixtureApp", "background"));
    assert_eq!(
        r[0]["error"],
        json!("target_exited: target exited or its pid was reused")
    );
    assert!(h.posted.borrow().is_empty());
    // A live process with no window on screen (a closed Store app kept
    // suspended) is not open either.
    let quiet = TargetBinding {
        pid: 99,
        start_time: 99,
    };
    let (mut c, mut brain, h) = session_with(Mode::Background, true, |cfg| {
        cfg.scope = CaptureScope::Private {
            display: 1,
            binding: quiet,
            name: "FixtureApp".into(),
        }
    });
    h.alive.borrow_mut().insert(99, 99);
    let r = command(&mut brain, &mut c, open("FixtureApp", "background"));
    assert_eq!(
        r[0]["error"],
        json!("target_not_shown: the shared app has no window on screen")
    );
}

#[test]
fn drive_opens_through_the_launcher_and_only_the_target_in_private_mode() {
    let open =
        |name: &str| json!([{"cmd_id": "c1", "line": format!("open \"{name}\""), "frame_seq": 1, "mode": "drive"}]);
    let drive = |private: bool| {
        let (client_end, brain_end) = mem_pair();
        let (backends, _) = fakes::backends(private.then_some(APP));
        let mut cfg = ClientConfig::new("freefall-test/0.1");
        cfg.mode = Mode::Drive;
        cfg.drive_consent = true;
        if private {
            cfg.scope = CaptureScope::Private {
                display: 1,
                binding: APP,
                name: "FixtureApp".into(),
            };
        }
        let mut brain = Brain(brain_end);
        brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
        let mut c = Client::new(cfg, client_end, backends);
        c.start(Duration::from_secs(1)).unwrap();
        brain.expect("session.create");
        (c, brain)
    };
    // No launcher: said plainly.
    let (mut c, mut brain) = drive(false);
    let r = command(&mut brain, &mut c, open("Notepad"));
    assert_eq!(
        r[0]["error"],
        json!("bad_command: this client cannot open apps or folders yet")
    );
    // A launcher: it gets the name and its answer is the result.
    let opened = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = opened.clone();
    let (mut c, mut brain) = drive(false);
    c.set_opener(Box::new(move |name| {
        log.borrow_mut().push(name.to_string());
        Ok("shell-open".into())
    }));
    let r = command(&mut brain, &mut c, open("Notepad"));
    assert_eq!(r[0]["observed"], json!({"via": "shell-open"}));
    assert_eq!(*opened.borrow(), ["Notepad"]);
    // Private mode: another app is never opened.
    let (mut c, mut brain) = drive(true);
    c.set_opener(Box::new(|_| panic!("must not open another app")));
    let r = command(&mut brain, &mut c, open("Notepad"));
    assert_eq!(r[0]["error"], json!("off_target_app"));
}

#[test]
fn client_state_never_names_another_app() {
    let (mut c, mut brain, _) = session(Mode::DryRun, true);
    let other = TargetBinding { pid: 7, start_time: 7 };
    c.send_state(vec![], Point { x: 1.0, y: 2.0 }, Some(other)).unwrap();
    assert_eq!(brain.expect("client.state")["frontmost_app"], Value::Null);
    c.send_state(vec![], Point { x: 1.0, y: 2.0 }, Some(APP)).unwrap();
    assert_eq!(brain.expect("client.state")["frontmost_app"], json!("FixtureApp"));
}

#[test]
fn a_wait_holds_back_later_commands_and_the_session_stays_responsive() {
    let (mut c, mut brain, _) = session(Mode::DryRun, false);
    let ids = |v: Value| -> Vec<Value> {
        let results = v["results"].as_array().unwrap();
        results.iter().map(|r| r["cmd_id"].clone()).collect()
    };
    let start = Instant::now();
    let line = |id: &str, line: &str| json!({"cmd_id": id, "line": line});
    brain.say(
        "computer.commands",
        json!({"cmds": [line("c1", "say \"a\""), line("c2", "wait 150"), line("c3", "say \"b\"")]}),
    );
    c.pump(T).unwrap();
    assert_eq!(ids(brain.expect("computer.command.results")), ["c1"]);
    // Frames, queries and more commands are handled while it waits.
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    brain.say("ax.query", json!({"query_id": "q1"}));
    c.pump(T).unwrap();
    brain.expect("ax.result");
    brain.say("computer.commands", json!({"cmds": [line("c4", "say \"c\"")]}));
    c.pump(T).unwrap();
    assert!(brain.idle(), "c4 keeps its place in the queue");
    while c.results.len() < 4 {
        c.pump(Duration::from_secs(5)).unwrap(); // returns when the wait is over, not after 5 s
    }
    let took = start.elapsed();
    assert!(
        took >= Duration::from_millis(150) && took < Duration::from_secs(3),
        "{took:?}"
    );
    assert_eq!(ids(brain.expect("computer.command.results")), ["c2", "c3", "c4"]);
}

#[test]
fn stop_cuts_a_wait_short_and_drops_what_follows() {
    let batch = json!({"cmds": [cmd("c1", "hold shift"), cmd("c2", "wait 60"), cmd("c3", "press a")]});
    let (mut c, mut brain, h) = drive_session();
    brain.say("computer.commands", batch.clone());
    c.pump(T).unwrap();
    brain.expect("computer.command.results");
    assert_eq!(c.on_user_event(CLICK).unwrap(), Decision::Interrupt);
    assert_eq!(
        brain.expect("computer.input.nack"),
        json!({"scope": "user-input", "cmd_ids": ["c2", "c3"], "released": ["shift"]})
    );
    let refused = brain.expect("computer.command.results")["results"].clone();
    assert_eq!(refused[1]["error"], json!("bad_command: interrupted by the user"));

    // The brain ends the task: nothing is sent back, and Shift comes up.
    brain.say("computer.commands", batch);
    c.pump(T).unwrap();
    brain.expect("computer.command.results");
    brain.say("computer.label.updated", json!({"label": "Paused"}));
    std::thread::sleep(Duration::from_millis(80)); // the wait is over too, but the task ended first
    c.pump(T).unwrap();
    c.pump(Duration::ZERO).unwrap();
    assert!(brain.idle());
    let posted: Vec<String> = h.posted.borrow().iter().map(|(_, e)| e.to_string()).collect();
    let once = ["key_down shift", "key_up shift"];
    assert_eq!(posted, [once, once].concat(), "never `press a`");
}

/// Accept a move between refusals. Leave input classification to the session.
struct OffTargetInput {
    inner: Box<dyn Input>,
    error: &'static str,
}

impl Input for OffTargetInput {
    fn name(&self) -> &'static str {
        self.inner.name()
    }

    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        if matches!(events, [PlannedEvent::MouseMove { .. }]) {
            self.inner.post(events, mode, target)
        } else {
            Err(self.error.into())
        }
    }

    fn release_all(&mut self) -> Result<Vec<String>, String> {
        self.inner.release_all()
    }
}

fn off_target_session(client: &str, mode: Mode, error: &'static str) -> (Client<MemTransport>, Brain, FakeHandles) {
    let (client_end, brain_end) = mem_pair();
    let (mut backends, h) = fakes::backends(Some(APP));
    backends.input = Box::new(OffTargetInput {
        inner: backends.input,
        error,
    });
    let mut cfg = ClientConfig::new(client);
    cfg.mode = mode;
    cfg.drive_consent = mode == Mode::Drive;
    cfg.scope = CaptureScope::Private {
        display: 1,
        binding: APP,
        name: "FixtureApp".into(),
    };
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    c.start(T).unwrap();
    brain.expect("session.create");
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    (c, brain, h)
}

#[test]
fn background_off_target_window_refusals_get_distinct_local_hints() {
    let (mut c, mut brain, h) = off_target_session("freefall-windows/0.1", Mode::Background, "off_target_window");
    let bg = |id: &str, line: &str| json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "background"});
    let r = command(
        &mut brain,
        &mut c,
        json!([
            bg("p1", "click 10 20"),
            bg("ok", "move 30 40"),
            bg("k1", r#"type "search words""#),
            bg("k2", "press return"),
            bg("p2", "scroll 20 30 0 1"),
        ]),
    );
    assert_eq!(r.len(), 5);
    for (res, id) in r.iter().zip(["p1", "ok", "k1", "k2", "p2"]) {
        assert_eq!(res["cmd_id"], id);
        assert_eq!(res["ok"], id == "ok");
        if id == "ok" {
            assert_eq!(res["observed"]["via"], "pid-events");
        } else {
            assert_eq!(res["error"], "off_target_window");
            assert!(res.get("observed").is_none());
        }
    }
    let pointer = "Background pointer input refused. Check that the requested point is inside the target window and unobstructed.";
    let keyboard = "Background keyboard/text input refused. Check that the target window is still open and the intended field is selected.";
    assert_eq!(
        c.refusal_hints().collect::<Vec<_>>(),
        [
            format!("p1: {pointer}"),
            format!("k1: {keyboard}"),
            format!("k2: {keyboard}"),
            format!("p2: {pointer}")
        ]
    );
    assert!(c.log.is_empty() && c.said.is_empty());
    assert_eq!(h.posted.borrow().len(), 1);
    assert_eq!(h.released.borrow().len(), 4);
}

#[test]
fn off_target_window_hints_stay_gated_to_exact_windows_background_post_failures() {
    let windows = "freefall-windows/0.1";
    for (client, mode, error) in [
        ("freefall-linux/0.1", Mode::Background, "off_target_window"),
        (windows, Mode::Drive, "off_target_window"),
        (
            windows,
            Mode::Background,
            "off_target_window: the target app is not in front",
        ),
        (windows, Mode::Background, "input: blocked part way (fake)"),
    ] {
        let (mut c, mut brain, _) = off_target_session(client, mode, error);
        let r = command(
            &mut brain,
            &mut c,
            json!([{"cmd_id": "c1", "line": "click 10 10", "frame_seq": 1}]),
        );
        assert_eq!(r[0]["error"], error);
        assert!(c.refusal_hints().next().is_none());
    }

    let (mut c, mut brain, _) = off_target_session(windows, Mode::Background, "off_target_window");
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "click 10 10", "frame_seq": 99},
            {"cmd_id": "c2", "line": "press #1", "frame_seq": 1, "element": {"table": "t9", "n": 1}},
        ]),
    );
    assert_eq!(r[0]["error"], "no_frame_mapping");
    assert_eq!(r[1]["error"], "stale_target");
    assert!(c.refusal_hints().next().is_none());

    c.cfg.scope = CaptureScope::FullScreen { display: 1 };
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c3", "line": "press return", "frame_seq": 1}]),
    );
    assert_eq!(r[0]["error"], "no_target_app");
    assert!(c.refusal_hints().next().is_none());
}

#[test]
fn drawings_never_cover_a_password_field() {
    use freefall_client_core::ui::UiEvent;
    use std::cell::RefCell;
    use std::rc::Rc;
    let (mut c, mut brain, h) = session(Mode::Guide, true);
    h.tree.borrow_mut().extend([
        button("Search", [100, 100, 80, 30], true),
        AxNode {
            role: "field".into(),
            title: Some("Password".into()),
            secure: true,
            enabled: true,
            owner: Some(APP),
            rect: [600, 300, 80, 30],
            ..Default::default()
        },
    ]);
    let seen: Rc<RefCell<Vec<UiEvent>>> = Rc::default();
    let sink = seen.clone();
    c.set_observer(Box::new(move |e| sink.borrow_mut().push(e)));
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    brain.expect("ax.elements");
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "d1", "line": "circle 640 315 40", "frame_seq": 1, "mode": "guide"},
            {"cmd_id": "d2", "line": "highlight 590 290 20 20", "frame_seq": 1, "mode": "guide"},
            {"cmd_id": "d3", "line": "point 300 300", "frame_seq": 1, "mode": "guide"},
            {"cmd_id": "d4", "line": "arrow 10 10 200 50", "frame_seq": 1, "mode": "guide"}
        ]),
    );
    assert_eq!(r[0]["ok"], json!(false), "{r:?}");
    assert!(r[0]["error"].as_str().unwrap().contains("password field"), "{r:?}");
    assert_eq!(r[1]["ok"], json!(false), "touching the field's corner is over it");
    assert_eq!(r[2]["ok"], json!(true));
    assert_eq!(r[3]["ok"], json!(true));
    let drawn = seen
        .borrow()
        .iter()
        .filter(|e| matches!(e, UiEvent::Draw { .. }))
        .count();
    assert_eq!(drawn, 2, "only the two clear of the password field were drawn");
}

fn login_tree() -> Vec<AxNode> {
    let field = |title: &str, rect| AxNode {
        role: "field".into(),
        title: Some(title.into()),
        enabled: true,
        owner: Some(APP),
        rect,
        ..Default::default()
    };
    let mut password = field("Password", [100, 200, 200, 30]);
    password.secure = true;
    password.value = Some("hunter2".into());
    vec![
        field("User", [100, 100, 200, 30]),
        password,
        button("Sign in", [100, 300, 80, 30], true),
    ]
}

#[test]
fn a_password_field_is_listed_by_role_and_frame_and_never_typed_into_without_a_yes() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    h.tree.borrow_mut().extend(login_tree());
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    let table = brain.expect("ax.elements");
    assert_eq!(
        table["elements"][1],
        json!({"n": 2, "role": "password", "x": 100, "y": 200, "w": 200, "h": 30}),
        "role and frame only"
    );
    assert!(!table.to_string().contains("hunter2") && !table.to_string().contains("Password"));

    let bg = |id: &str, line: &str| json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "background"});
    let yes = |id: &str, line: &str| json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "background", "confirmed": true});
    let el = |n| json!({"table": "t1", "n": n});
    let posted = |h: &FakeHandles| h.posted.borrow().len();

    // Click into the password field, then type: refused until the yes.
    let r = command(&mut brain, &mut c, json!([bg("c1", "click 150 215")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    let before = posted(&h);
    let r = command(&mut brain, &mut c, json!([bg("c2", "type \"hunter2\"")]));
    assert_eq!(
        (r[0]["ok"].clone(), r[0]["error"].clone()),
        (json!(false), json!("secure_field"))
    );
    assert_eq!(posted(&h), before, "nothing typed");
    let r = command(
        &mut brain,
        &mut c,
        // Return in the password field submits it: it needs its own yes.
        json!([yes("c3", "type \"hunter2\""), yes("c4", "press return")]),
    );
    assert_eq!(
        (r[0]["ok"].clone(), r[1]["ok"].clone()),
        (json!(true), json!(true)),
        "{r:?}"
    );
    assert!(posted(&h) > before, "typed after the yes");

    // A click into the user field: typing there runs unasked.
    let r = command(
        &mut brain,
        &mut c,
        json!([bg("c5", "click 150 115"), bg("c6", "type \"ada\"")]),
    );
    assert_eq!(
        (r[0]["ok"].clone(), r[1]["ok"].clone()),
        (json!(true), json!(true)),
        "{r:?}"
    );

    // Any element line on the password row, with or without the yes, is
    // refused first in Background: it would focus the field and steal the
    // foreground. So the brain never asks for a line that cannot run, and
    // the hint says how: click it, then type.
    let before = posted(&h);
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c7", "line": "type #2 \"x\"", "frame_seq": 1, "mode": "background", "element": el(2)},
            {"cmd_id": "c8", "line": "type #2 \"x\"", "frame_seq": 1, "mode": "background", "element": el(2), "confirmed": true},
            {"cmd_id": "c9", "line": "press #2", "frame_seq": 1, "mode": "background", "element": el(2)},
            {"cmd_id": "c9b", "line": "focus #2", "frame_seq": 1, "mode": "background", "element": el(2)},
        ]),
    );
    for res in &r {
        assert_eq!(res["error"], json!(privacy::SECURE_BACKGROUND_FOCUS), "{r:?}");
    }
    assert!(privacy::SECURE_BACKGROUND_FOCUS.ends_with("click it, then type"));
    assert_eq!(posted(&h), before, "nothing typed");
    assert!(h.acted.borrow().is_empty(), "not focused");

    // A click into the user field: typing runs unasked.
    let r = command(
        &mut brain,
        &mut c,
        json!([bg("c10", "click 150 115"), bg("c11", "type \"y\"")]),
    );
    assert_eq!(
        (r[0]["ok"].clone(), r[1]["ok"].clone()),
        (json!(true), json!(true)),
        "{r:?}"
    );

    // The OS reports the password field focused (Tab, autofocus): refused.
    h.tree.borrow_mut()[1].focused = true;
    let r = command(
        &mut brain,
        &mut c,
        json!([bg("c12", "type \"y\""), yes("c13", "type \"y\"")]),
    );
    assert_eq!(r[0]["error"], json!("secure_field"));
    assert_eq!(r[1]["ok"], json!(true));
}

fn login_session(mode: Mode) -> (Client<MemTransport>, Brain, FakeHandles) {
    let (mut c, mut brain, h) = session(mode, true);
    h.tree.borrow_mut().extend(login_tree());
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    brain.expect("ax.elements");
    (c, brain, h)
}

#[test]
fn a_confirmed_type_into_a_password_row_focuses_it_and_types_keys_in_drive() {
    let (mut c, mut brain, h) = login_session(Mode::Drive);
    c.cfg.drive_consent = true;
    let drive = |id: &str, line: &str, confirmed: bool| json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "drive", "element": {"table": "t1", "n": 2}, "confirmed": confirmed});
    let before = h.posted.borrow().len();
    let r = command(&mut brain, &mut c, json!([drive("d1", "type #2 \"x\"", false)]));
    assert_eq!(r[0]["error"], json!("secure_field"), "{r:?}");
    assert!(h.acted.borrow().is_empty(), "not even focused");
    let r = command(
        &mut brain,
        &mut c,
        json!([
            drive("d2", "type #2 \"x\"", true),
            {"cmd_id": "d3", "line": "type \"more\"", "frame_seq": 1, "mode": "drive"},
        ]),
    );
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    assert_eq!(
        *h.acted.borrow(),
        vec![(String::new(), AxAction::Focus)],
        "focused by role and frame only, never an AX value"
    );
    assert!(h.posted.borrow().len() > before, "typed as keys");
    assert_eq!(r[1]["error"], json!("secure_field"), "focus is there now");
}

fn bg(id: &str, line: &str) -> Value {
    json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "background"})
}

fn yes(id: &str, line: &str) -> Value {
    json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "background", "confirmed": true})
}

/// Found in review: Return and Space into a focused password field were
/// posted without a yes.
#[test]
fn return_or_space_into_a_password_field_needs_a_yes() {
    let (mut c, mut brain, h) = login_session(Mode::Background);
    h.tree.borrow_mut()[1].focused = true;
    let before = h.posted.borrow().len();
    let lines = [
        "press return",
        "press enter",
        "press space",
        "press shift+return",
        "press cmd+return",
        "hold return",
        "hold space",
    ];
    for (i, line) in lines.iter().enumerate() {
        let r = command(&mut brain, &mut c, json!([bg(&format!("c{i}"), line)]));
        assert_eq!(r[0]["error"], json!("secure_field"), "{line}: {r:?}");
    }
    assert_eq!(h.posted.borrow().len(), before, "nothing posted");
    let r = command(&mut brain, &mut c, json!([yes("y1", "press return")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    // Other keys are not refused for the field: Tab moves on, Cmd+Space is a shortcut.
    for (i, line) in ["press tab", "press cmd+space", "press escape"].iter().enumerate() {
        let r = command(&mut brain, &mut c, json!([bg(&format!("o{i}"), line)]));
        assert_eq!(r[0]["ok"], json!(true), "{line}: {r:?}");
    }
}

/// Found in review: a focus read that fails (a timeout, a dead bus) counted as "not a
/// password field", so the keys went out. It counts as one now.
#[test]
fn a_focus_read_that_fails_counts_as_a_password_field() {
    let (mut c, mut brain, h) = login_session(Mode::Background);
    *h.ax_fail.borrow_mut() = Some("probe: AX read timed out".into());
    let before = h.posted.borrow().len();
    for (i, line) in ["type \"hunter2\"", "press return", "press space"].iter().enumerate() {
        let r = command(&mut brain, &mut c, json!([bg(&format!("c{i}"), line)]));
        assert_eq!(r[0]["error"], json!("secure_field"), "{line}: {r:?}");
    }
    assert_eq!(h.posted.borrow().len(), before, "nothing posted");
    let r = command(&mut brain, &mut c, json!([yes("y1", "type \"hunter2\"")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    assert!(h.posted.borrow().len() > before);
}

/// Found in review: the client reads focus once, before it types, so a Tab inside the
/// line moves into a field it never checked (the password field). Such a
/// line needs a yes; Tab at the end, with nothing after it, does not.
#[test]
fn a_tab_then_more_text_in_one_line_needs_a_yes() {
    let (mut c, mut brain, h) = login_session(Mode::Background);
    let r = command(&mut brain, &mut c, json!([bg("c1", "click 150 115")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    let before = h.posted.borrow().len();
    for (i, line) in [
        "type \"ada\\thunter2\"",
        "type \"ada\\thunter2\\n\"",
        "type \"ada\\t \"",
    ]
    .iter()
    .enumerate()
    {
        let r = command(&mut brain, &mut c, json!([bg(&format!("t{i}"), line)]));
        assert_eq!(r[0]["error"], json!("secure_field"), "{line}: {r:?}");
    }
    assert_eq!(h.posted.borrow().len(), before, "nothing typed");
    let r = command(&mut brain, &mut c, json!([yes("y1", "type \"ada\\thunter2\"")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    let r = command(
        &mut brain,
        &mut c,
        json!([bg("c2", "click 150 115"), bg("c3", "type \"ada\\t\"")]),
    );
    assert_eq!(
        (r[0]["ok"].clone(), r[1]["ok"].clone()),
        (json!(true), json!(true)),
        "{r:?}"
    );
}

#[test]
fn dry_run_types_nothing_so_it_is_never_refused() {
    let (mut c, mut brain, h) = session(Mode::DryRun, true);
    h.tree.borrow_mut().extend(login_tree());
    h.tree.borrow_mut()[1].focused = true;
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    // The focused password field reaches the brain by role only.
    let state = brain.expect("client.state");
    assert_eq!(state["ax_focus"], json!({"role": privacy::SECURE_ROLE, "title": ""}));
    brain.expect("ax.elements");
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c1", "line": "type \"x\"", "frame_seq": 1, "mode": "dry-run"}]),
    );
    assert_eq!(r[0]["observed"]["via"], json!("dry-run"));
    assert!(h.posted.borrow().is_empty());
}

/// The newest frame after `n` more captures on top of frame 1.
const fn newest_after(n: usize) -> u32 {
    n as u32 + 1
}

/// Capture `n` frames, draining what each capture sends.
fn capture_frames(c: &mut Client<MemTransport>, brain: &mut Brain, n: usize) {
    for _ in 0..n {
        assert!(c.capture_once().unwrap());
        while brain.0.recv(Duration::ZERO).unwrap().is_some() {}
    }
}

/// Capture until frame 1 has left the client's frame history, so a line that
/// names frame 1 names an expired frame. The newest is then
/// `newest_after(KEEP_FRAMES)`.
fn expire_frame_one(c: &mut Client<MemTransport>, brain: &mut Brain) {
    capture_frames(c, brain, KEEP_FRAMES);
    let r = command(brain, c, json!([bg("probe", "move 1 1")]));
    assert_eq!(r[0]["error"], json!("no_frame_mapping"), "frame 1 expired: {r:?}");
}

/// Capture until frame 1 is older than the newest SECRET_KEEP_FRAMES: keys
/// into a password field may no longer name it, while pointer lines still
/// map on it. The newest is then `newest_after(SECRET_KEEP_FRAMES)`.
fn age_frame_one_past_the_secret_bound(c: &mut Client<MemTransport>, brain: &mut Brain) {
    capture_frames(c, brain, SECRET_KEEP_FRAMES);
    let r = command(brain, c, json!([bg("probe", "move 1 1")]));
    assert_eq!(r[0]["ok"], json!(true), "frame 1 still maps a pointer line: {r:?}");
}

const SECRET_NEWEST: u32 = newest_after(SECRET_KEEP_FRAMES);

fn bg_expired(id: &str, line: &str) -> Value {
    json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "background"})
}

fn confirmed(mut cmd: Value) -> Value {
    cmd["confirmed"] = json!(true);
    cmd
}

/// Public #3018: keys and text no longer need their frame, except into a
/// password field. On an expired frame (or none named), Return, Space and
/// typed text into a focused password field are refused with
/// `no_frame_mapping`, with or without the yes, and nothing is posted, as on
/// main: credentials are only typed against the frame the user saw. Text that
/// tabs out and types on is refused the same way whatever the focus. On a
/// live frame the confirmed line still posts.
#[test]
fn keys_on_an_expired_frame_never_reach_a_password_field_even_with_a_yes() {
    let (mut c, mut brain, h) = login_session(Mode::Background);
    age_frame_one_past_the_secret_bound(&mut c, &mut brain);
    h.tree.borrow_mut()[1].focused = true;
    let before = h.posted.borrow().len();
    for (i, line) in [
        "type \"hunter2\"",
        "press return",
        "press enter",
        "press space",
        "press cmd+return",
        "hold return",
    ]
    .iter()
    .enumerate()
    {
        let r = command(&mut brain, &mut c, json!([bg_expired(&format!("c{i}"), line)]));
        assert_eq!(r[0]["error"], json!("no_frame_mapping"), "{line}: {r:?}");
        let r = command(
            &mut brain,
            &mut c,
            json!([confirmed(bg_expired(&format!("y{i}"), line))]),
        );
        assert_eq!(r[0]["error"], json!("no_frame_mapping"), "confirmed {line}: {r:?}");
        let r = command(
            &mut brain,
            &mut c,
            json!([confirmed(
                json!({"cmd_id": format!("n{i}"), "line": line, "mode": "background"})
            )]),
        );
        assert_eq!(
            r[0]["error"],
            json!("no_frame_mapping"),
            "confirmed {line} without a frame: {r:?}"
        );
    }
    assert_eq!(h.posted.borrow().len(), before, "nothing posted, not even with the yes");

    // On the live frame the yes still types.
    let live = |id: &str, line: &str| json!({"cmd_id": id, "line": line, "frame_seq": SECRET_NEWEST, "mode": "background", "confirmed": true});
    let r = command(&mut brain, &mut c, json!([live("l1", "press return")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    let after_return = h.posted.borrow().len();
    assert!(after_return > before, "posted after the yes on a live frame");
    let r = command(&mut brain, &mut c, json!([live("l2", "type \"hunter2\"")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    assert!(
        h.posted.borrow().len() > after_return,
        "typed after the yes on a live frame"
    );

    // Focus elsewhere: keys and text on the expired frame run unasked.
    h.tree.borrow_mut()[1].focused = false;
    let before = h.posted.borrow().len();
    let r = command(
        &mut brain,
        &mut c,
        json!([
            bg_expired("k1", "type \"ada\""),
            bg_expired("k2", "press tab"),
            bg_expired("k3", "hold shift"),
            bg_expired("k4", "release shift"),
            bg_expired("k5", "press return"),
        ]),
    );
    assert_eq!(r.len(), 5, "{r:?}");
    for res in &r {
        assert_eq!(res["ok"], json!(true), "{r:?}");
    }
    assert!(h.posted.borrow().len() > before, "keys posted");
    // But text that leaves the field and types on is refused on an expired
    // frame, yes or not, whatever the focus.
    let before = h.posted.borrow().len();
    let r = command(&mut brain, &mut c, json!([bg_expired("t1", "type \"ada\\thunter2\"")]));
    assert_eq!(r[0]["error"], json!("no_frame_mapping"), "{r:?}");
    let r = command(
        &mut brain,
        &mut c,
        json!([confirmed(bg_expired("t2", "type \"ada\\thunter2\""))]),
    );
    assert_eq!(r[0]["error"], json!("no_frame_mapping"), "{r:?}");
    assert_eq!(h.posted.borrow().len(), before, "nothing typed");
    // On the live frame it still asks, then runs with the yes.
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "t3", "line": "type \"ada\\thunter2\"", "frame_seq": SECRET_NEWEST, "mode": "background"}]),
    );
    assert_eq!(r[0]["error"], json!("secure_field"), "{r:?}");
    let r = command(&mut brain, &mut c, json!([live("t4", "type \"ada\\thunter2\"")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    assert!(h.posted.borrow().len() > before, "typed after the yes on a live frame");
}

/// A click into the password field on a live frame is remembered after that
/// frame expires: typing on afterwards against the expired frame is refused
/// with `no_frame_mapping`, yes or not, and nothing is posted.
#[test]
fn a_click_into_a_password_field_still_counts_after_its_frame_expires() {
    let (mut c, mut brain, h) = login_session(Mode::Background);
    let r = command(&mut brain, &mut c, json!([bg("c1", "click 150 215")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    age_frame_one_past_the_secret_bound(&mut c, &mut brain);
    let before = h.posted.borrow().len();
    for (i, line) in ["type \"hunter2\"", "press return"].iter().enumerate() {
        let r = command(&mut brain, &mut c, json!([bg_expired(&format!("c{i}"), line)]));
        assert_eq!(r[0]["error"], json!("no_frame_mapping"), "{line}: {r:?}");
        let r = command(
            &mut brain,
            &mut c,
            json!([confirmed(bg_expired(&format!("y{i}"), line))]),
        );
        assert_eq!(r[0]["error"], json!("no_frame_mapping"), "confirmed {line}: {r:?}");
    }
    assert_eq!(h.posted.borrow().len(), before, "nothing typed");
}

/// Public #3018 keeps pointer lines fail-closed: on an expired frame, or with
/// no frame named at all, move, click, double, drag and scroll are refused
/// with `no_frame_mapping` and nothing is posted.
#[test]
fn pointer_lines_on_an_expired_frame_fail_closed() {
    let (mut c, mut brain, h) = login_session(Mode::Background);
    expire_frame_one(&mut c, &mut brain);
    let before = h.posted.borrow().len();
    let pointer = [
        "move 10 20",
        "click 150 115",
        "double 150 115",
        "drag 10 20 30 40",
        "scroll 10 20 0 120",
    ];
    for (i, line) in pointer.iter().enumerate() {
        let r = command(&mut brain, &mut c, json!([bg_expired(&format!("p{i}"), line)]));
        assert_eq!(r[0]["error"], json!("no_frame_mapping"), "{line}: {r:?}");
        let r = command(
            &mut brain,
            &mut c,
            json!([{"cmd_id": format!("n{i}"), "line": line, "mode": "background"}]),
        );
        assert_eq!(
            r[0]["error"],
            json!("no_frame_mapping"),
            "{line} without a frame: {r:?}"
        );
    }
    assert_eq!(h.posted.borrow().len(), before, "nothing posted");
    // The newest frame still maps them.
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "ok", "line": "move 10 20", "frame_seq": newest_after(KEEP_FRAMES), "mode": "background"}]),
    );
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
}

/// A Private-mode target whose one window the user can minimize (or move to
/// another desktop): the window list then shows it as not on screen, as the
/// Linux and Windows backends do.
fn hideable_session() -> (Client<MemTransport>, Brain, std::rc::Rc<std::cell::Cell<bool>>) {
    use freefall_client_core::backend::{Capture, Frame};
    use freefall_client_core::privacy::{CapturePlan, WindowInfo};
    use std::cell::Cell;
    use std::rc::Rc;

    struct Hideable {
        inner: fakes::FakeCapture,
        away: Rc<Cell<bool>>,
    }

    impl Capture for Hideable {
        fn displays(&self) -> Vec<DisplayInfo> {
            self.inner.displays()
        }
        fn display_bounds(&self, display: u32) -> Option<[f64; 4]> {
            self.inner.display_bounds(display)
        }
        fn windows(&self) -> Vec<WindowInfo> {
            vec![WindowInfo {
                owner: APP,
                rect: [100.0, 100.0, 800.0, 500.0],
                on_screen: !self.away.get(),
            }]
        }
        fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String> {
            self.inner.grab(display, plan)
        }
    }

    let away = Rc::new(Cell::new(false));
    let (client_end, brain_end) = mem_pair();
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "test"}));
    let (mut backends, _h) = fakes::backends(Some(APP));
    backends.capture = Box::new(Hideable {
        inner: fakes::FakeCapture {
            owner: Some(APP),
            ..Default::default()
        },
        away: away.clone(),
    });
    let mut cfg = ClientConfig::new("freefall-linux/0.1");
    cfg.mode = Mode::Background;
    cfg.platform = Some("linux".into());
    cfg.scope = CaptureScope::Private {
        display: 1,
        binding: APP,
        name: "FixtureApp".into(),
    };
    let mut c = Client::new(cfg, client_end, backends);
    c.start(T).unwrap();
    brain.expect("session.create");
    (c, brain, away)
}

/// Everything the client sent until it went quiet, binary frames as "media".
fn drain(brain: &mut Brain) -> Vec<(String, Value)> {
    std::iter::from_fn(|| brain.within(Duration::from_millis(50))).collect()
}

#[test]
fn a_hidden_target_window_is_reported_as_a_frame_hold_until_it_is_back() {
    // Public #3401 (Xvfb + openbox, the GTK fixture shared with --private):
    // the user minimizes the window, the client stops sending frames and
    // used to say nothing, so the brain went on with the last picture as if
    // it were current. The client now says it holds frames, on the first
    // capture that finds no window: the brain's settle waits 1.5 s after an
    // action, and the next turn must already know the picture is old.
    let (mut c, mut brain, away) = hideable_session();
    assert!(c.capture_once().unwrap());
    let first = drain(&mut brain);
    assert_eq!(first[0].0, "media");
    assert!(
        first
            .iter()
            .all(|(k, d)| k != "client.state" || d.get("frames_held").is_none())
    );

    away.set(true); // minimized, or moved to another desktop
    assert!(!c.capture_once().unwrap());
    let held = drain(&mut brain);
    assert_eq!(held.len(), 1, "{held:?}");
    let (kind, state) = &held[0];
    assert_eq!(kind, "client.state");
    assert_eq!(state["frames_held"], "the window is minimized or on another desktop");
    assert!(state["frames_held_since"].as_f64().is_some(), "{state}");
    // Validated against the brain's own schema (unknown fields rejected).
    let _: freefall_client_core::protocol::brain::ClientState = serde_json::from_value(state.clone()).unwrap();

    // Still away: no frame and no repeat of the report.
    assert!(!c.capture_once().unwrap());
    assert!(drain(&mut brain).is_empty());

    // Back: the hold is cleared before the next frame goes out.
    away.set(false);
    assert!(c.capture_once().unwrap());
    let back = drain(&mut brain);
    assert_eq!(back[0].0, "client.state", "{back:?}");
    assert!(back[0].1.get("frames_held").is_none(), "{back:?}");
    assert!(back[0].1.get("frames_held_since").is_none(), "{back:?}");
    assert_eq!(back[1].0, "media", "{back:?}");
    // Later reports (focus) never carry an old hold.
    assert!(
        back.iter()
            .all(|(k, d)| k != "client.state" || d.get("frames_held").is_none())
    );
}

#[test]
fn a_locked_pc_or_a_permission_prompt_pauses_the_screen_and_says_why() {
    let away: std::rc::Rc<std::cell::RefCell<Option<&'static str>>> = Default::default();
    let (client_end, brain_end) = mem_pair();
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "test"}));
    let (mut backends, _h) = fakes::backends(None);
    let capture = fakes::FakeCapture {
        away: away.clone(),
        ..Default::default()
    };
    let grabs = capture.grabs.clone();
    backends.capture = Box::new(capture);
    let mut c = Client::new(ClientConfig::new("test"), client_end, backends);
    c.start(Duration::from_secs(1)).unwrap();
    assert!(c.capture_once().unwrap());
    drain(&mut brain);

    // Each reason is told once, and nothing is even captured meanwhile.
    for why in ["a prompt is open", "the PC is locked"] {
        *away.borrow_mut() = Some(why);
        assert!(!c.capture_once().unwrap());
        assert!(!c.capture_once().unwrap());
        let held = drain(&mut brain);
        assert_eq!(held.len(), 1, "{held:?}");
        assert_eq!(held[0].1["frames_held"], why);
    }
    assert_eq!(*grabs.borrow(), 1);

    *away.borrow_mut() = None;
    assert!(c.capture_once().unwrap());
    let back = drain(&mut brain);
    assert!(back[0].1.get("frames_held").is_none(), "{back:?}");
    assert_eq!(back[1].0, "media", "{back:?}");
}

#[test]
fn a_target_hidden_from_the_first_capture_is_reported_too() {
    let (mut c, mut brain, away) = hideable_session();
    away.set(true);
    assert!(!c.capture_once().unwrap());
    let held = drain(&mut brain);
    assert_eq!(held.len(), 1, "{held:?}");
    assert_eq!(
        held[0].1["frames_held"],
        "the window is minimized or on another desktop"
    );
}

#[test]
fn a_refused_or_failed_element_line_keeps_password_click_tracking() {
    let (mut c, mut brain, h) = login_session(Mode::Drive);
    c.cfg.drive_consent = true;
    let drive = |id: &str, line: &str| json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "drive"});
    let drive_el = |id: &str, line: &str, n: u32| json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "drive", "element": {"table": "t1", "n": n}});

    // Click into the password field (OS does not report keyboard focus on it).
    let r = command(&mut brain, &mut c, json!([drive("d1", "click 150 215")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    let before = h.posted.borrow().len();

    // An unconfirmed element type on the password row is refused and must not
    // clear the earlier click tracking.
    let r = command(
        &mut brain,
        &mut c,
        json!([drive_el("d2", "type #2 \"x\"", 2), drive("d3", "type \"hunter2\"")]),
    );
    assert_eq!(r[0]["error"], json!("secure_field"), "{r:?}");
    assert_eq!(r[1]["error"], json!("secure_field"), "{r:?}");
    assert_eq!(h.posted.borrow().len(), before, "nothing typed");

    // A failing AX action on another element also leaves focus where it was.
    *h.ax_act_fail.borrow_mut() = Some("bad_command: element has no press action".into());
    let r = command(&mut brain, &mut c, json!([drive_el("d4", "press #3", 3)]));
    assert_eq!(
        r[0]["error"],
        json!("bad_command: element has no press action"),
        "{r:?}"
    );
    *h.ax_act_fail.borrow_mut() = None;

    let r = command(&mut brain, &mut c, json!([drive("d5", "press return")]));
    assert_eq!(r[0]["error"], json!("secure_field"), "{r:?}");
    assert_eq!(h.posted.borrow().len(), before, "Return not posted");
}

#[test]
fn non_focusing_element_actions_keep_password_focus_until_another_element_is_focused() {
    // Background: click password field, then non-focusing AX insert and press
    // on other elements leave keyboard focus in the password field.
    let (mut c, mut brain, h) = login_session(Mode::Background);
    let bg_el = |id: &str, line: &str, n: u32| json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "background", "element": {"table": "t1", "n": n}});
    let r = command(&mut brain, &mut c, json!([bg("b1", "click 150 215")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    let before = h.posted.borrow().len();
    let r = command(
        &mut brain,
        &mut c,
        json!([
            bg_el("b2", "type #1 \"ada\"", 1),
            bg_el("b3", "press #3", 3),
            bg("b4", "type \"hunter2\""),
        ]),
    );
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    assert_eq!(r[1]["ok"], json!(true), "{r:?}");
    assert_eq!(r[2]["error"], json!("secure_field"), "{r:?}");
    assert_eq!(h.posted.borrow().len(), before, "nothing typed");

    // Drive: confirmed type on the password row sets `secure_focus`; non-focusing
    // AX insert/press keep it set, while an explicit `focus #1` clears it.
    let (mut c, mut brain, h) = login_session(Mode::Drive);
    c.cfg.drive_consent = true;
    let drive = |id: &str, line: &str| json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "drive"});
    let drive_el = |id: &str, line: &str, n: u32| json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "drive", "element": {"table": "t1", "n": n}});
    let r = command(
        &mut brain,
        &mut c,
        json!([{
            "cmd_id": "d1",
            "line": "type #2 \"x\"",
            "frame_seq": 1,
            "mode": "drive",
            "element": {"table": "t1", "n": 2},
            "confirmed": true
        }]),
    );
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    let before = h.posted.borrow().len();
    let r = command(
        &mut brain,
        &mut c,
        json!([
            drive_el("d2", "type #1 \"ada\"", 1),
            drive_el("d3", "press #3", 3),
            drive("d4", "type \"more\""),
            drive("d5", "press return"),
        ]),
    );
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    assert_eq!(r[1]["ok"], json!(true), "{r:?}");
    assert_eq!(r[2]["error"], json!("secure_field"), "{r:?}");
    assert_eq!(r[3]["error"], json!("secure_field"), "{r:?}");
    assert_eq!(h.posted.borrow().len(), before, "nothing posted");

    // Focusing a non-password field moves keyboard focus away.
    let r = command(
        &mut brain,
        &mut c,
        json!([drive_el("d6", "focus #1", 1), drive("d7", "type \"ada\"")]),
    );
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    assert_eq!(r[1]["ok"], json!(true), "{r:?}");
    assert!(h.posted.borrow().len() > before, "typed into User field");
}

/// Hands out `events` once, as soon as `read` says the slow read ran.
fn after(read: impl Fn() -> bool + 'static, events: Vec<UserEvent>) -> Box<dyn FnMut() -> Vec<UserEvent>> {
    let mut events = Some(events);
    Box::new(move || {
        if read() {
            events.take().unwrap_or_default()
        } else {
            Vec::new()
        }
    })
}

fn esc_after(read: impl Fn() -> bool + 'static) -> Box<dyn FnMut() -> Vec<UserEvent>> {
    after(read, vec![esc(1.0), esc(1.2)])
}

#[test]
fn a_stop_during_a_screen_read_sends_nothing_of_it() {
    // Esc twice while the frame is grabbed: the frame stays here.
    let (mut c, mut brain, h) = session(Mode::DryRun, true);
    h.tree.borrow_mut().push(button("Send", [40, 50, 100, 40], true));
    let grabs = h.grabs.clone();
    c.set_user_monitor(esc_after(move || *grabs.borrow() == 1));
    assert!(!c.capture_once().unwrap(), "no frame was sent");
    assert!(c.stopped());
    assert_eq!(brain.expect("computer.input.nack")["scope"], json!("escape"));
    assert!(brain.idle(), "neither the frame nor the controls");
    assert!(h.ax_reads.borrow().is_empty(), "the controls are not read any more");
    c.send_text("open the menu").unwrap();
    assert!(brain.idle(), "a request after the stop would start a task");

    // While the controls are read: they stay here.
    let (mut c, mut brain, h) = session(Mode::DryRun, true);
    h.tree.borrow_mut().push(button("Send", [40, 50, 100, 40], true));
    let reads = h.ax_reads.clone();
    c.set_user_monitor(esc_after(move || reads.borrow().len() == 1));
    c.capture_once().unwrap();
    assert!(c.stopped());
    brain.expect("media");
    brain.expect("media.frame.meta");
    assert_eq!(brain.expect("computer.input.nack")["scope"], json!("escape"));
    assert!(brain.idle(), "no controls after the stop");

    // While the brain's own question about the controls is answered.
    let (mut c, mut brain, h) = session(Mode::DryRun, true);
    h.tree.borrow_mut().push(button("Send", [40, 50, 100, 40], true));
    assert!(c.capture_once().unwrap());
    for kind in ["media", "media.frame.meta", "ax.elements"] {
        brain.expect(kind);
    }
    let reads = h.ax_reads.clone();
    c.set_user_monitor(esc_after(move || reads.borrow().len() == 2));
    brain.say("ax.query", json!({"query_id": "q1", "query": "elements"}));
    c.pump(T).unwrap();
    assert!(c.stopped());
    assert_eq!(brain.expect("computer.input.nack")["scope"], json!("escape"));
    assert!(brain.idle(), "no answer after the stop");
}

/// Runs `cmds` while the user does `events` once the controls were read (a read
/// can take seconds in a busy app): the notice, each result and what was done.
fn during_the_read(
    (mut c, mut brain, h): (Client<MemTransport>, Brain, FakeHandles),
    cmds: Value,
    events: Vec<UserEvent>,
) -> (Value, Vec<Value>, FakeHandles) {
    c.cfg.drive_consent = c.cfg.mode == Mode::Drive;
    let (reads, before) = (h.ax_reads.clone(), h.ax_reads.borrow().len());
    c.set_user_monitor(after(move || reads.borrow().len() > before, events));
    brain.say("computer.commands", json!({ "cmds": cmds }));
    c.pump(T).unwrap();
    let nack = brain.expect("computer.input.nack");
    let results = brain.expect("computer.command.results")["results"].clone();
    if c.stopped() && nack["scope"] == json!("user-input") {
        // In Drive the first Esc is a takeover already; the second then stops.
        let stop = brain.expect("computer.input.nack");
        assert_eq!((&stop["scope"], &stop["cmd_ids"]), (&json!("escape"), &json!([])));
    }
    assert!(brain.idle(), "each line is answered once");
    (nack, results.as_array().unwrap().clone(), h)
}

#[test]
fn a_stop_or_takeover_while_a_line_reads_the_controls_ends_that_line_too() {
    let press = |mode: &str| json!({"cmd_id": "c1", "line": "press #3", "frame_seq": 1, "mode": mode, "element": {"table": "t1", "n": 3}});
    let typed = |mode: &str| json!({"cmd_id": "c1", "line": "type \"ada\"", "frame_seq": 1, "mode": mode});
    let stop = || vec![esc(1.0), esc(1.2)];
    for (mode, events, scope, first) in [
        (Mode::Background, stop(), "escape", press("background")),
        (Mode::Background, stop(), "escape", typed("background")),
        (Mode::Drive, stop(), "user-input", typed("drive")),
        (Mode::Drive, vec![CLICK], "user-input", press("drive")),
        (Mode::Drive, vec![CLICK], "user-input", typed("drive")),
    ] {
        let what = format!("{scope} during {first}");
        let next = json!({"cmd_id": "c2", "line": "press f5", "frame_seq": 1, "mode": mode.as_str()});
        let (nack, results, h) = during_the_read(login_session(mode), json!([first, next]), events);
        assert_eq!(
            (&nack["scope"], &nack["cmd_ids"]),
            (&json!(scope), &json!(["c1", "c2"])),
            "{what}"
        );
        assert_eq!(results.len(), 2, "{what}: {results:?}");
        for (r, id) in results.iter().zip(["c1", "c2"]) {
            assert_eq!(r["cmd_id"], json!(id), "{what}");
            assert_eq!(r["error"], json!("bad_command: interrupted by the user"), "{what}");
        }
        assert!(h.posted.borrow().is_empty() && h.acted.borrow().is_empty(), "{what}");
    }
}

#[test]
fn a_stop_while_a_password_field_takes_the_focus_types_nothing() {
    let (mut c, mut brain, h) = login_session(Mode::Drive);
    c.cfg.drive_consent = true;
    let acted = h.acted.clone();
    c.set_user_monitor(esc_after(move || !acted.borrow().is_empty()));
    let line = json!({"cmd_id": "c1", "line": "type #2 \"x\"", "frame_seq": 1, "mode": "drive", "element": {"table": "t1", "n": 2}, "confirmed": true});
    brain.say("computer.commands", json!({"cmds": [line]}));
    c.pump(T).unwrap();
    brain.expect("computer.input.nack");
    let r = brain.expect("computer.command.results")["results"].clone();
    assert_eq!(r.as_array().map(Vec::len), Some(1));
    assert_eq!(r[0]["error"], json!("bad_command: interrupted by the user"));
    assert!(c.stopped() && h.posted.borrow().is_empty());
}

#[test]
fn a_click_while_a_background_line_reads_the_controls_stops_nothing() {
    // The user keeps working in another app there.
    let (mut c, mut brain, h) = login_session(Mode::Background);
    let (reads, before) = (h.ax_reads.clone(), h.ax_reads.borrow().len());
    c.set_user_monitor(after(move || reads.borrow().len() > before, vec![CLICK]));
    let r = command(&mut brain, &mut c, json!([bg("c1", "type \"ada\"")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
}

#[test]
fn the_backend_hears_of_the_yes_for_that_line_only() {
    let (mut c, mut brain, h) = login_session(Mode::Background);
    let r = command(
        &mut brain,
        &mut c,
        json!([yes("c1", "type \"a\""), bg("c2", "type \"b\"")]),
    );
    assert!(r[0]["ok"] == json!(true) && r[1]["ok"] == json!(true), "{r:?}");
    assert_eq!(*h.allowed_secure.borrow(), [true, false]);
}

#[test]
fn a_read_that_may_have_missed_the_focus_counts_as_a_password_field() {
    let (mut c, mut brain, h) = login_session(Mode::Background);
    *h.ax_cut_short.borrow_mut() = true;
    let r = command(&mut brain, &mut c, json!([bg("c1", "type \"ada\"")]));
    assert_eq!(r[0]["error"], json!("secure_field"), "{r:?}");
    // Only the window says it has the keyboard: which field is not known.
    let fields = h.tree.borrow_mut().split_off(0);
    h.tree.borrow_mut().push(AxNode {
        role: "window".into(),
        focused: true,
        enabled: true,
        owner: Some(APP),
        rect: [0, 0, 640, 400],
        children: fields,
        ..Default::default()
    });
    let r = command(&mut brain, &mut c, json!([bg("c2", "type \"ada\"")]));
    assert_eq!(r[0]["error"], json!("secure_field"), "{r:?}");
    // The focused field was seen.
    h.tree.borrow_mut()[0].children[0].focused = true;
    let r = command(&mut brain, &mut c, json!([bg("c3", "type \"ada\"")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
}

#[test]
fn an_answer_about_controls_says_when_the_read_failed_or_left_something_out() {
    let (mut c, mut brain, h) = login_session(Mode::Background);
    let mut ask = |c: &mut Client<MemTransport>| {
        brain.say("ax.query", json!({"query_id": "q", "query": "elements"}));
        c.pump(T).unwrap();
        brain.expect("ax.result")
    };
    let whole = ask(&mut c);
    assert_eq!(whole["elements"].as_array().unwrap().len(), 3);
    assert!(whole.get("truncated").is_none(), "{whole}");
    *h.ax_cut_short.borrow_mut() = true;
    let part = ask(&mut c);
    assert_eq!(
        (&part["truncated"], part["elements"].as_array().unwrap().len()),
        (&json!(true), 3)
    );
    *h.ax_cut_short.borrow_mut() = false;
    *h.ax_fail.borrow_mut() = Some("uia: no answer".into());
    let none = ask(&mut c);
    assert_eq!((&none["truncated"], &none["elements"]), (&json!(true), &json!([])));
}

#[test]
fn a_password_field_that_may_have_taken_the_focus_counts_as_focused() {
    let no_answer = "app_not_responding: the app did not answer in time, so this may or may not have worked";
    for (why, want) in [(no_answer, "secure_field"), ("stale_target", "ok")] {
        let (mut c, mut brain, h) = login_session(Mode::Drive);
        c.cfg.drive_consent = true;
        *h.ax_act_fail.borrow_mut() = Some(why.into());
        let drive = |line: &str| json!({"cmd_id": "c", "line": line, "frame_seq": 1, "mode": "drive"});
        let mut focus = drive("focus #2");
        focus["element"] = json!({"table": "t1", "n": 2});
        let r = command(&mut brain, &mut c, json!([focus, drive("type \"ada\"")]));
        assert_eq!(r[0]["error"], json!(why));
        assert_eq!(r[1]["error"].as_str().unwrap_or("ok"), want, "{why}");
    }
}

#[test]
fn a_takeover_during_the_grab_drops_the_frame_from_before_it() {
    // The brain takes a frame that follows the notice as a newer screen.
    let (mut c, mut brain, h) = drive_session();
    brain.say(
        "computer.commands",
        json!({"cmds": [cmd("c1", "wait 5000"), cmd("c2", "press a")]}),
    );
    c.pump(T).unwrap();
    let before = *h.grabs.borrow();
    let grabs = h.grabs.clone();
    c.set_user_monitor(after(move || *grabs.borrow() > before, vec![CLICK]));
    assert!(!c.capture_once().unwrap(), "the frame from before the click is dropped");
    assert!(!c.stopped());
    let nack = brain.expect("computer.input.nack");
    assert_eq!(
        (&nack["scope"], &nack["cmd_ids"]),
        (&json!("user-input"), &json!(["c1", "c2"]))
    );
    brain.expect("computer.command.results"); // both refused
    assert!(brain.idle(), "no frame follows the notice");
    assert!(c.capture_once().unwrap(), "the next frame is sent");
    brain.expect("media");
}

#[test]
fn other_input_during_a_screen_read_still_sends_it() {
    // One Esc, or a click while nothing runs, is not a stop.
    for event in [esc(1.0), CLICK] {
        let (mut c, mut brain, h) = session(Mode::DryRun, true);
        h.tree.borrow_mut().push(button("Send", [40, 50, 100, 40], true));
        c.set_user_monitor(monitor(vec![vec![event], vec![]]));
        assert!(c.capture_once().unwrap());
        assert!(!c.stopped());
        for kind in ["media", "media.frame.meta", "ax.elements"] {
            brain.expect(kind);
        }
        assert!(brain.idle());
    }
}

#[test]
fn a_failed_grab_is_tried_again_and_thirty_in_a_row_end_the_run() {
    let (mut c, mut brain, h) = session(Mode::DryRun, true);
    let lost = || Some("capture: the device was reset".to_string());
    *h.grab_fail.borrow_mut() = lost();
    for n in 1..30 {
        assert!(!c.capture_once().unwrap(), "failure {n} is tried again");
    }
    assert!(brain.idle(), "no frame and no table");
    *h.grab_fail.borrow_mut() = None;
    assert!(c.capture_once().unwrap(), "one good frame starts the count again");
    *h.grab_fail.borrow_mut() = lost();
    for _ in 1..30 {
        assert!(!c.capture_once().unwrap());
    }
    assert_eq!(
        c.capture_once().unwrap_err(),
        "capture failed 30 times in a row: capture: the device was reset"
    );
    assert!(c.log.contains(&"no frame: capture: the device was reset".to_string()));
}

#[test]
fn an_event_the_client_cannot_read_is_dropped_and_not_quoted() {
    let (mut c, mut brain, _h) = session(Mode::DryRun, false);
    brain.say("computer.commands", json!({"cmds": "type \"hunter2\""}));
    assert!(c.pump(T).unwrap().is_none());
    brain.0.send_text("hunter2".into()).unwrap();
    assert!(c.pump(T).unwrap().is_none());
    assert_eq!(c.log, ["bad event: computer.commands", "bad event: not a message"]);
    brain.say("say", json!({"text": "still here"}));
    assert!(matches!(c.pump(T).unwrap(), Some(BrainEvent::Say(_))));
}

#[test]
fn a_failed_control_read_keeps_the_run_and_clears_the_old_table() {
    let (mut c, mut brain, h) = session(Mode::DryRun, true);
    let field = AxNode {
        role: "field".into(),
        focused: true,
        ..button("Name", [40, 50, 100, 40], true)
    };
    h.tree.borrow_mut().push(field);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    assert!(!brain.expect("client.state")["ax_focus"].is_null());
    assert_eq!(brain.expect("ax.elements")["elements"][0]["title"], json!("Name"));

    *h.ax_fail.borrow_mut() = Some("uia: no answer".into());
    assert!(c.capture_once().unwrap(), "the frame still goes out");
    brain.expect("media");
    brain.expect("media.frame.meta");
    let state = brain.expect("client.state");
    assert!(
        state["ax_focus"].is_null(),
        "where the focus is now is unknown: {state}"
    );
    let table = brain.expect("ax.elements");
    assert_eq!(table["elements"], json!([]), "{table}");
    assert_eq!(
        table["truncated"],
        json!(true),
        "not a proof of an empty window: {table}"
    );
    assert!(c.log.contains(&"no table: uia: no answer".to_string()));

    // The brain's own question gets an answer without controls.
    brain.say("ax.query", json!({"query_id": "q1", "query": "elements"}));
    c.pump(T).unwrap();
    assert_eq!(brain.expect("ax.result")["elements"], json!([]));
    assert!(c.log.contains(&"no elements: uia: no answer".to_string()));

    // The same controls again go out in full, not as `unchanged`.
    *h.ax_fail.borrow_mut() = None;
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    brain.expect("client.state");
    let table = brain.expect("ax.elements");
    assert_eq!(table["elements"][0]["title"], json!("Name"), "{table}");
}
/// Public #2741: pointer lines map on any of the last KEEP_FRAMES frames, so
/// a click the model planned a minute ago still lands where it saw it. Keys
/// into a password field keep their tight bound: a frame past the
/// newest SECRET_KEEP_FRAMES is refused for them, yes or not, while a plain
/// pointer line on that same frame runs.
const _: () = assert!(SECRET_KEEP_FRAMES == 16 && KEEP_FRAMES >= 256);

#[test]
fn a_frame_past_the_newest_16_is_refused_for_a_password_field_but_maps_a_pointer_line() {
    let (mut c, mut brain, h) = login_session(Mode::Background);
    capture_frames(&mut c, &mut brain, SECRET_KEEP_FRAMES);
    h.tree.borrow_mut()[1].focused = true;
    let before = h.posted.borrow().len();
    let r = command(&mut brain, &mut c, json!([confirmed(bg("k1", "type \"hunter2\""))]));
    assert_eq!(r[0]["error"], json!("no_frame_mapping"), "{r:?}");
    let r = command(&mut brain, &mut c, json!([confirmed(bg("k2", "press return"))]));
    assert_eq!(r[0]["error"], json!("no_frame_mapping"), "{r:?}");
    assert_eq!(h.posted.borrow().len(), before, "nothing typed into the password field");
    // One frame younger is inside the bound: the yes types.
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "k3", "line": "press return", "frame_seq": 2, "mode": "background", "confirmed": true}]),
    );
    assert_eq!(r[0]["ok"], json!(true), "frame 2 is the 16th newest: {r:?}");
    // A pointer line on frame 1 still maps, and so does one on a frame
    // KEEP_FRAMES - 1 captures back.
    h.tree.borrow_mut()[1].focused = false;
    let r = command(&mut brain, &mut c, json!([bg("p1", "click 150 115")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    capture_frames(&mut c, &mut brain, KEEP_FRAMES - 1 - SECRET_KEEP_FRAMES);
    let r = command(&mut brain, &mut c, json!([bg("p2", "move 10 20")]));
    assert_eq!(r[0]["ok"], json!(true), "frame 1 is the oldest kept: {r:?}");
    capture_frames(&mut c, &mut brain, 1);
    let r = command(&mut brain, &mut c, json!([bg("p3", "move 10 20")]));
    assert_eq!(
        r[0]["error"],
        json!("no_frame_mapping"),
        "frame 1 left the history: {r:?}"
    );
}

/// Full-screen Drive: the click goes to whatever window is under the point,
/// on a frame up to KEEP_FRAMES old, so the input backend is told of each
/// frame and checks each pointer line against its own frame before anything
/// is posted. A changed window or control fails closed with `stale_target`.
#[test]
fn full_screen_drive_checks_each_pointer_line_against_its_frame() {
    let (mut c, mut brain, h) = drive_session();
    assert_eq!(*h.frames_sent.borrow(), vec![(1, 1)]);
    let r = command(&mut brain, &mut c, json!([cmd("c1", "click 10 20")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    assert_eq!(*h.frames_checked.borrow(), vec![1]);

    h.stale_frames.borrow_mut().push(1);
    let before = h.posted.borrow().len();
    for (i, line) in [
        "click 10 20",
        "double 10 20",
        "drag 10 20 30 40",
        "scroll 10 20 0 120",
        "move 5 5",
    ]
    .iter()
    .enumerate()
    {
        let r = command(&mut brain, &mut c, json!([cmd(&format!("s{i}"), line)]));
        assert_eq!(r[0]["error"], json!("stale_target"), "{line}: {r:?}");
    }
    assert_eq!(h.posted.borrow().len(), before, "nothing posted on a changed screen");
    // Keys go where focus is, not to a point: not checked.
    let checked = h.frames_checked.borrow().len();
    let r = command(&mut brain, &mut c, json!([cmd("k1", "press a")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    assert_eq!(h.frames_checked.borrow().len(), checked);
    // A newer frame of the same screen clicks.
    capture_frames(&mut c, &mut brain, 1);
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c2", "line": "click 10 20", "frame_seq": 2, "mode": "drive"}]),
    );
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    // Frames the session no longer maps may be forgotten by the backend.
    capture_frames(&mut c, &mut brain, KEEP_FRAMES);
    let last = *h.frames_sent.borrow().last().unwrap();
    let newest = newest_after(KEEP_FRAMES + 1);
    assert_eq!(last, (newest, newest + 1 - KEEP_FRAMES as u32));
}

/// Private and Background mode keep input on the bound target (checked by
/// the backend as before), and dry-run posts nothing: no frame layout is
/// remembered or checked.
#[test]
fn only_full_screen_drive_checks_the_frame_layout() {
    for (mode, private) in [(Mode::Drive, true), (Mode::Background, true), (Mode::DryRun, false)] {
        let (mut c, mut brain, h) = session_with(mode, private, |cfg| cfg.drive_consent = true);
        assert!(c.capture_once().unwrap());
        while brain.0.recv(Duration::ZERO).unwrap().is_some() {}
        h.stale_frames.borrow_mut().push(1);
        let r = command(
            &mut brain,
            &mut c,
            json!([{"cmd_id": "c1", "line": "click 150 115", "frame_seq": 1, "mode": mode.as_str()}]),
        );
        assert_eq!(r[0]["ok"], json!(true), "{mode:?} private={private}: {r:?}");
        assert!(h.frames_sent.borrow().is_empty(), "{mode:?}");
        assert!(h.frames_checked.borrow().is_empty(), "{mode:?}");
    }
}
