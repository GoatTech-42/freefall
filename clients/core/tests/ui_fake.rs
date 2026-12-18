//! The UI view of a session (labels, speech, drawings, confirmations, stop),
//! with the fake backends: nothing on this machine is captured or touched.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use freefall_client_core::fakes;
use freefall_client_core::media;
use freefall_client_core::protocol::Mode;
use freefall_client_core::safety::{ConfirmPolicy, UserEvent, UserEventKind};
use freefall_client_core::transport::{Incoming, MemTransport, Transport, mem_pair};
use freefall_client_core::ui::{ConfirmAnswer, DrawOp, UiEvent};
use freefall_client_core::{Client, ClientConfig};
use serde_json::{Value, json};

const T: Duration = Duration::from_millis(200);

struct Brain(MemTransport);

impl Brain {
    fn say(&mut self, kind: &str, data: Value) {
        let env = json!({"type": kind, "id": "evt_b", "session": "s_1", "ts": 1.0, "data": data});
        self.0.send_text(env.to_string()).unwrap();
    }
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
}

type Events = Rc<RefCell<Vec<UiEvent>>>;
type Answers = Rc<RefCell<Vec<ConfirmAnswer>>>;

fn session(mode: Mode, ask: bool) -> (Client<MemTransport>, Brain, Events, Answers) {
    let (client_end, brain_end) = mem_pair();
    let (backends, _h) = fakes::backends(None);
    let mut cfg = ClientConfig::new("freefall-test/0.1");
    cfg.mode = mode;
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    c.start(Duration::from_secs(1)).unwrap();
    brain.expect("session.create");
    let events: Events = Rc::default();
    let sink = events.clone();
    c.set_observer(Box::new(move |e| sink.borrow_mut().push(e)));
    let answers: Answers = Rc::default();
    if ask {
        c.cfg.confirm = ConfirmPolicy::Ask;
        let src = answers.clone();
        c.set_answer_source(Box::new(move || std::mem::take(&mut *src.borrow_mut())));
    }
    (c, brain, events, answers)
}

fn with_frame(c: &mut Client<MemTransport>, brain: &mut Brain) {
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
}

fn run(brain: &mut Brain, c: &mut Client<MemTransport>, cmds: Value) -> Vec<Value> {
    brain.say("computer.commands", json!({ "cmds": cmds }));
    c.pump(T).unwrap();
    brain.expect("computer.command.results")["results"]
        .as_array()
        .unwrap()
        .clone()
}

fn esc(t: f64) -> UserEvent {
    UserEvent {
        kind: UserEventKind::KeyDown { escape: true },
        tag: 0,
        t,
    }
}

#[test]
fn drawings_reach_the_ui_in_points_and_post_nothing_in_every_mode() {
    for mode in [Mode::DryRun, Mode::Guide] {
        let (mut c, mut brain, events, _) = session(mode, false);
        with_frame(&mut c, &mut brain);
        let m = mode.as_str();
        let r = run(
            &mut brain,
            &mut c,
            json!([
                {"cmd_id": "c1", "line": "circle 100 200 30 \"here\"", "frame_seq": 1, "mode": m},
                {"cmd_id": "c2", "line": "arrow 10 10 110 60", "frame_seq": 1, "mode": m},
                {"cmd_id": "c3", "line": "highlight 20 30 200 100", "frame_seq": 1, "mode": m},
                {"cmd_id": "c4", "line": "point 640 400", "frame_seq": 1, "mode": m},
                {"cmd_id": "c5", "line": "clear", "mode": m},
            ]),
        );
        assert!(r.iter().all(|x| x["ok"] == json!(true)), "{r:?}");
        assert!(r.iter().all(|x| x["observed"]["via"] == json!("overlay")), "{r:?}");
        let ops: Vec<DrawOp> = events
            .borrow()
            .iter()
            .filter_map(|e| {
                if let UiEvent::Draw { op } = e {
                    Some(op.clone())
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(ops.len(), 5);
        // The fake display is 1280x800 points at (0,0), the frame 1280x800 pixels.
        assert_eq!(
            ops[0],
            DrawOp::Circle {
                x: 100.5,
                y: 200.5,
                r: 30.0,
                label: Some("here".into())
            }
        );
        assert_eq!(
            ops[1],
            DrawOp::Arrow {
                x1: 10.5,
                y1: 10.5,
                x2: 110.5,
                y2: 60.5,
                label: None
            }
        );
        assert_eq!(
            ops[2],
            DrawOp::Highlight {
                x: 20.0,
                y: 30.0,
                w: 200.0,
                h: 100.0,
                label: None
            }
        );
        assert_eq!(
            ops[3],
            DrawOp::Point {
                x: 640.5,
                y: 400.5,
                label: None
            }
        );
        assert_eq!(ops[4], DrawOp::Clear);
    }
}

#[test]
fn a_bad_drawing_is_refused_not_drawn() {
    let (mut c, mut brain, events, _) = session(Mode::DryRun, false);
    with_frame(&mut c, &mut brain);
    let r = run(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "circle 5000 5000 10", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c2", "line": "circle 10 10 0", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c3", "line": "circle 10 10 5", "frame_seq": 99, "mode": "dry-run"},
            {"cmd_id": "c4", "line": "arrow 1 2 3", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c5", "line": "clear now", "mode": "dry-run"},
        ]),
    );
    assert!(r.iter().all(|x| x["ok"] == json!(false)), "{r:?}");
    assert!(events.borrow().iter().all(|e| !matches!(e, UiEvent::Draw { .. })));
}

#[test]
fn labels_speech_errors_and_tasks_are_observed() {
    let (mut c, mut brain, events, _) = session(Mode::DryRun, false);
    brain.say("computer.label.updated", json!({"label": "Thinking"}));
    brain.say("say", json!({"text": "hello"}));
    brain.say("error", json!({"code": "model", "message": "no key"}));
    brain.say("task.updated", json!({"task_id": 1, "state": "done", "title": "t"}));
    for _ in 0..4 {
        c.pump(T).unwrap();
    }
    let ev = events.borrow();
    assert!(matches!(&ev[0], UiEvent::Label { label, .. } if label == "Thinking"));
    assert!(matches!(&ev[1], UiEvent::Say { text } if text == "hello"));
    assert!(matches!(&ev[2], UiEvent::Error { code, .. } if code == "model"));
    assert!(matches!(&ev[3], UiEvent::Task { state, .. } if state == "done"));
}

fn ask(brain: &mut Brain, c: &mut Client<MemTransport>, id: &str, countdown: f64) {
    brain.say(
        "confirm.request",
        json!({"confirm_id": id, "cmd_id": "c1", "summary": "press return (send)", "countdown_s": countdown}),
    );
    c.pump(T).unwrap();
}

#[test]
fn a_confirmation_waits_for_the_user_then_follows_the_answer() {
    let (mut c, mut brain, events, answers) = session(Mode::DryRun, true);
    ask(&mut brain, &mut c, "k1", 60.0);
    assert!(
        matches!(&events.borrow()[0], UiEvent::Confirm { confirm_id, countdown_s, .. } if confirm_id == "k1" && *countdown_s == 60.0)
    );
    assert!(brain.idle(), "no reply until the user answers");

    // An answer for an id that is not open changes nothing.
    answers.borrow_mut().push(ConfirmAnswer {
        confirm_id: "zzz".into(),
        approved: true,
    });
    c.pump(Duration::from_millis(1)).unwrap();
    assert!(brain.idle());

    answers.borrow_mut().push(ConfirmAnswer {
        confirm_id: "k1".into(),
        approved: true,
    });
    c.pump(Duration::from_millis(1)).unwrap();
    assert_eq!(
        brain.expect("confirm.reply"),
        json!({"confirm_id": "k1", "approved": true})
    );
    assert!(matches!(
        events.borrow().last().unwrap(),
        UiEvent::ConfirmClosed {
            approved: true,
            reason: "answered",
            ..
        }
    ));

    // Cancel.
    ask(&mut brain, &mut c, "k2", 60.0);
    answers.borrow_mut().push(ConfirmAnswer {
        confirm_id: "k2".into(),
        approved: false,
    });
    c.pump(Duration::from_millis(1)).unwrap();
    assert_eq!(
        brain.expect("confirm.reply"),
        json!({"confirm_id": "k2", "approved": false})
    );
}

#[test]
fn no_answer_in_time_is_a_denial() {
    let (mut c, mut brain, events, _) = session(Mode::DryRun, true);
    ask(&mut brain, &mut c, "k1", 0.05);
    std::thread::sleep(Duration::from_millis(80));
    c.pump(Duration::from_millis(1)).unwrap();
    assert_eq!(
        brain.expect("confirm.reply"),
        json!({"confirm_id": "k1", "approved": false})
    );
    assert!(matches!(
        events.borrow().last().unwrap(),
        UiEvent::ConfirmClosed {
            approved: false,
            reason: "timeout",
            ..
        }
    ));
}

#[test]
fn esc_twice_denies_what_is_open_and_stops_everything() {
    let (mut c, mut brain, events, answers) = session(Mode::DryRun, true);
    ask(&mut brain, &mut c, "k1", 60.0);
    c.on_user_event(esc(0.0)).unwrap();
    c.on_user_event(esc(0.1)).unwrap();
    assert!(c.stopped());
    assert_eq!(
        brain.expect("confirm.reply"),
        json!({"confirm_id": "k1", "approved": false})
    );
    assert!(events.borrow().iter().any(|e| matches!(e, UiEvent::Stopped)));
    assert_eq!(brain.expect("computer.input.nack")["scope"], json!("escape"));
    // After a stop nothing new is asked, and a late "Now" cannot approve.
    ask(&mut brain, &mut c, "k2", 60.0);
    assert_eq!(
        brain.expect("confirm.reply"),
        json!({"confirm_id": "k2", "approved": false})
    );
    answers.borrow_mut().push(ConfirmAnswer {
        confirm_id: "k2".into(),
        approved: true,
    });
    c.pump(Duration::from_millis(1)).unwrap();
}

#[test]
fn without_a_ui_policy_confirmations_are_still_denied() {
    let (mut c, mut brain, events, _) = session(Mode::DryRun, false);
    ask(&mut brain, &mut c, "k1", 60.0);
    assert_eq!(
        brain.expect("confirm.reply"),
        json!({"confirm_id": "k1", "approved": false})
    );
    assert!(events.borrow().iter().all(|e| !matches!(e, UiEvent::Confirm { .. })));
}

#[test]
fn push_to_talk_audio_goes_out_as_audio_in_frames_then_the_end_event() {
    use freefall_client_core::ui::AudioMsg;
    let (mut c, mut brain, _events, _) = session(Mode::DryRun, false);
    let queue: Rc<RefCell<Vec<AudioMsg>>> = Rc::default();
    let src = queue.clone();
    c.set_audio_source(Box::new(move || std::mem::take(&mut *src.borrow_mut())));
    queue.borrow_mut().push(AudioMsg::Chunk(vec![1, 0, 2, 0]));
    queue.borrow_mut().push(AudioMsg::Chunk(vec![3, 0]));
    queue.borrow_mut().push(AudioMsg::End);
    c.pump(Duration::from_millis(1)).unwrap();
    for want_seq in [1, 2] {
        match brain.0.recv(T).unwrap().unwrap() {
            Incoming::Binary(b) => {
                let (kind, _ts, seq, payload) = media::decode(&b).unwrap();
                assert_eq!(kind, media::MediaKind::AudioIn);
                assert_eq!(seq, want_seq);
                assert_eq!(payload.len() % 2, 0);
            }
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(brain.expect("input.audio.end"), json!({}));
    assert!(brain.idle());
}

#[test]
fn audio_after_a_stop_is_never_sent() {
    use freefall_client_core::ui::AudioMsg;
    let (mut c, mut brain, _events, _) = session(Mode::DryRun, false);
    c.on_user_event(esc(0.0)).unwrap();
    c.on_user_event(esc(0.1)).unwrap();
    brain.expect("computer.input.nack");
    c.send_audio(&[1, 0]).unwrap();
    c.end_audio().unwrap();
    let _ = AudioMsg::End;
    assert!(brain.idle());
}

#[test]
fn an_audio_error_from_the_brain_is_kept_for_the_voice_session() {
    let (mut c, mut brain, _events, _) = session(Mode::DryRun, false);
    brain.say(
        "error",
        json!({"code": "audio_empty", "message": "No audio: hold the talk keys"}),
    );
    c.pump(T).unwrap();
    assert_eq!(c.audio_error.as_deref(), Some("No audio: hold the talk keys"));
}

#[test]
fn clicks_and_drags_tell_the_ui_where_the_pointer_goes_even_in_dry_run() {
    let (mut c, mut brain, events, _) = session(Mode::DryRun, false);
    with_frame(&mut c, &mut brain);
    let r = run(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "click 100 200", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c2", "line": "drag 10 10 110 60", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c3", "line": "type \"hi\"", "frame_seq": 1, "mode": "dry-run"},
        ]),
    );
    assert!(r.iter().all(|x| x["ok"] == json!(true)), "{r:?}");
    let points: Vec<(f64, f64, String)> = events
        .borrow()
        .iter()
        .filter_map(|e| match e {
            UiEvent::Pointer { x, y, action } => Some((*x, *y, action.clone())),
            _ => None,
        })
        .collect();
    // The fake display is 1280x800 points at (0,0), the frame 1280x800 pixels:
    // the same mapping drawings get. Typing has no point.
    assert_eq!(
        points,
        vec![
            (100.5, 200.5, "click".to_string()),
            (10.5, 10.5, "move".to_string()),
            (110.5, 60.5, "drag".to_string()),
        ]
    );
}
