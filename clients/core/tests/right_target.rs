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

// ------------------------------------------------------- frames and tables

#[test]
fn a_click_planned_on_a_much_older_frame_still_maps() {
    let mut rig = Rig::showing(Mode::Drive, vec![button("Go", [0, 0, 40, 20])]);
    for i in 0..40 {
        // Another table each time: a slow model outlives many of them too.
        rig.h.tree.borrow_mut().truncate(1);
        rig.h
            .tree
            .borrow_mut()
            .push(node("text", &format!("{i}"), [0, 40, 40, 20], vec![]));
        rig.capture();
    }
    assert_eq!(rig.run_on(1, "t1", &["click 200 200", "press #1"]), ["ok", "ok"]);
}

#[test]
fn a_pointer_line_is_refused_when_its_window_or_display_moved() {
    let window = |x| WindowInfo {
        owner: APP,
        rect: [x, 100.0, 800.0, 500.0],
        on_screen: true,
    };
    let mut rig = Rig::showing(Mode::Drive, vec![]);
    rig.h.windows.borrow_mut()[0] = window(160.0);
    for line in [
        "click 200 200",
        "move 200 200",
        "drag 200 200 300 300",
        "scroll 200 200 0 120",
    ] {
        assert_eq!(rig.run(line), STALE, "{line}");
    }
    assert!(rig.posted().is_empty());
    // Keys do not go by position.
    assert_eq!(rig.run("press f5"), "ok");
    // The next frame shows it where it is.
    rig.capture();
    assert_eq!(rig.run_on(2, "t1", &["click 200 200"]), ["ok"]);

    // The whole screen: only the display can move.
    let mut rig = Rig::new(Mode::Drive, false);
    rig.capture();
    assert_eq!(rig.run("click 200 200"), "ok");
    *rig.h.moved_to.borrow_mut() = Some([1280.0, 0.0]);
    assert_eq!(rig.run("click 200 200"), STALE);
}

#[test]
fn a_window_that_opened_over_the_point_refuses_it_and_one_beside_it_does_not() {
    let mut rig = Rig::showing(Mode::Drive, vec![]);
    let popup = |rect| WindowInfo {
        owner: APP,
        rect,
        on_screen: true,
    };
    // A menu far from the point, and another app's window over it: that one
    // is judged by the backend, which knows what is on top.
    rig.h.windows.borrow_mut().push(popup([600.0, 400.0, 100.0, 80.0]));
    rig.h.windows.borrow_mut().push(WindowInfo {
        owner: TargetBinding { pid: 7, start_time: 7 },
        ..popup([0.0, 0.0, 1280.0, 800.0])
    });
    assert_eq!(rig.run("click 200 200"), "ok");
    // Frame pixels are larger than points here: (200, 200) is near (219, 221).
    rig.h.windows.borrow_mut().push(popup([180.0, 180.0, 100.0, 100.0]));
    assert_eq!(rig.run("click 200 200"), STALE);
}

#[test]
fn a_window_the_agent_drags_moves_under_it() {
    let mut rig = Rig::showing(Mode::Drive, vec![]);
    assert_eq!(rig.run_on(1, "t1", &["move 200 20", "hold mouse"]), ["ok", "ok"]);
    rig.h.windows.borrow_mut()[0].rect[0] = 150.0;
    assert_eq!(rig.run_on(1, "t1", &["move 300 20", "release mouse"]), ["ok", "ok"]);
}

#[test]
fn a_dry_run_still_plans_a_click_after_the_window_moved() {
    let mut rig = Rig::showing(Mode::DryRun, vec![]);
    rig.h.windows.borrow_mut()[0].rect[0] = 300.0;
    assert_eq!(rig.run("click 200 200"), "ok");
}

// --------------------------------------------------- which control is meant

/// One OK button in window `window` of the app.
fn ok_in(window: i64) -> AxNode {
    AxNode {
        window: Some(window),
        ..node(
            "window",
            "Reports",
            [0, 0, 400, 300],
            vec![button("OK", [10, 10, 60, 20])],
        )
    }
}

#[test]
fn a_numbered_press_stays_in_the_window_it_was_planned_for() {
    let mut rig = Rig::showing(Mode::Background, vec![ok_in(1)]);
    // Another window with the same button in the same place, on top of it.
    rig.h.tree.borrow_mut().insert(0, ok_in(2));
    assert_eq!(rig.run("press #1"), "ok", "the one it was planned for is still there");
    rig.h.tree.borrow_mut().pop();
    assert_eq!(rig.run("press #1"), STALE, "only the other window's is left");
    assert_eq!(rig.h.acted.borrow().len(), 1);
    // Its number never reaches the brain, and the same page in the other
    // window is a new table, not an unchanged one.
    let table = rig.capture().pop().unwrap().1;
    assert_eq!(table["table"], "t2");
    assert!(table["elements"][0].get("window").is_none());
}

/// A list of `(name, detail)` rows, each with a Delete button.
fn list(rows: &[(&str, &str)]) -> Vec<AxNode> {
    rows.iter()
        .enumerate()
        .map(|(i, (name, detail))| {
            let y = 40 * i as i64;
            node(
                "row",
                "",
                [0, y, 600, 40],
                vec![
                    node("text", name, [0, y, 200, 40], vec![]),
                    node("text", detail, [200, y, 200, 40], vec![]),
                    button("Delete", [500, y + 5, 60, 30]),
                ],
            )
        })
        .collect()
}

/// The number of the Delete button in row `i` of `list`: the rows (untitled)
/// and the buttons are controls, in reading order.
fn delete(i: usize) -> String {
    format!("press #{}", 2 * i + 2)
}

#[test]
fn a_list_that_shifted_refuses_the_same_button_in_another_row() {
    let rows = [("Alice", "Mon"), ("Bob", "Tue"), ("Carol", "Wed")];
    for (after, why) in [
        (&rows[1..], "the first row went away"),
        (&[("Dave", "Thu"), rows[0], rows[1]][..], "one came in on top"),
        (
            &[("Alice", "Fri"), rows[1], rows[2], rows[0]][..],
            "its namesake came in",
        ),
    ] {
        let mut rig = Rig::showing(Mode::Background, list(&rows));
        *rig.h.tree.borrow_mut() = list(after);
        assert_eq!(rig.run(&delete(0)), STALE, "{why}");
        assert!(rig.h.acted.borrow().is_empty(), "{why}");
    }
    // Rows that differ in a number only, one of them gone.
    let mut rig = Rig::showing(Mode::Background, list(&[("Invoice 12", ""), ("Invoice 13", "")]));
    *rig.h.tree.borrow_mut() = list(&[("Invoice 13", "")]);
    assert_eq!(rig.run(&delete(0)), STALE);
}

#[test]
fn a_row_whose_own_text_moves_on_is_still_that_row() {
    let was = [("Alice", "2 min ago"), ("Bob", "Unpaid"), ("Inbox 3", "Mon")];
    let mut rig = Rig::showing(Mode::Background, list(&was));
    *rig.h.tree.borrow_mut() = list(&[("Alice", "3 min ago, typing"), ("Bob", "Paid"), ("Inbox 4", "Mon")]);
    for i in 0..3 {
        assert_eq!(rig.run(&delete(i)), "ok", "row {i}");
    }
}

/// The app with a dialog over it: its title, its texts, and OK as #1.
fn dialog(title: &str, texts: &[&str]) -> Vec<AxNode> {
    let mut children: Vec<AxNode> = texts
        .iter()
        .enumerate()
        .map(|(i, t)| node("text", t, [100, 100 + 20 * i as i64, 300, 20], vec![]))
        .collect();
    children.push(button("OK", [100, 300, 60, 20]));
    children.push(field("New name", "", [100, 330, 200, 20]));
    vec![AxNode {
        dialog: true,
        ..node("window", title, [90, 90, 400, 300], children)
    }]
}

#[test]
fn a_dialog_that_asks_something_else_refuses_the_same_button() {
    for (was, is) in [
        (("Reports", "Save changes?"), ("Reports", "Delete all reports?")),
        (("Reports", "Delete Report 12?"), ("Reports", "Delete Report 13?")),
        (("Save", ""), ("Erase disk", "")),
    ] {
        let mut rig = Rig::showing(Mode::Background, dialog(was.0, &[was.1]));
        *rig.h.tree.borrow_mut() = dialog(is.0, &[is.1]);
        assert_eq!(rig.run("press #1"), STALE, "{was:?} to {is:?}");
        assert_eq!(rig.run(r#"type #2 "x""#), "ok", "typing in it answers nothing");
    }
    // The dialog is new: the same button was on the page before.
    let mut rig = Rig::showing(Mode::Background, vec![button("OK", [100, 300, 60, 20])]);
    *rig.h.tree.borrow_mut() = dialog("Erase disk?", &[]);
    assert_eq!(rig.run("press #1"), STALE);
}

#[test]
fn a_countdown_a_clock_or_a_calculator_display_is_the_same_dialog() {
    for (was, is) in [
        ("Restarting in 30 seconds", "Restarting in 24 seconds"),
        ("Arrêt dans 1 minute", "Arrêt dans 0 minute"),
        ("Copied 12% (3 MB)", "Copied 57% (14 MB)"),
        ("Call 00:59", "Call 01:04"),
        ("Auto in 30s", "Auto in 9s"),
        ("12.50", "0"),
    ] {
        let mut rig = Rig::showing(Mode::Background, dialog("Calculator", &[was]));
        *rig.h.tree.borrow_mut() = dialog("Calculator", &[is]);
        assert_eq!(rig.run("press #1"), "ok", "{was:?} to {is:?}");
    }
}

/// `dialog` with a Cancel button (#2) and, when `running`, a progress bar.
fn progress_dialog(title: &str, texts: &[&str], running: bool) -> Vec<AxNode> {
    let mut out = dialog(title, texts);
    out[0].children.push(button("Cancel", [200, 300, 60, 20]));
    if running {
        out[0].children.push(node("progress", "", [100, 270, 300, 10], vec![]));
    }
    out
}

#[test]
fn a_dialog_whose_text_runs_on_still_takes_its_buttons() {
    // With a progress bar the text names the file or the step it is at.
    for (was, is) in [
        ("Copying holiday.jpg", "Copying report.docx"),
        ("Unpacking files", "Registering components"),
        ("About 312 items remaining", "About 298 items remaining"),
    ] {
        let mut rig = Rig::showing(Mode::Background, progress_dialog("5% complete", &[was], true));
        *rig.h.tree.borrow_mut() = progress_dialog("62% complete", &[is], true);
        assert_eq!(rig.run("press #1"), "ok", "{was:?} to {is:?}");
        assert_eq!(rig.run("press #2"), "ok", "Cancel, {was:?} to {is:?}");
    }
    // A count without one, and Cancel whatever the text says.
    let mut rig = Rig::showing(
        Mode::Background,
        progress_dialog("Moving", &["312 items remaining"], false),
    );
    *rig.h.tree.borrow_mut() = progress_dialog("Moving", &["298 items remaining"], false);
    assert_eq!(rig.run("press #1"), "ok");
    *rig.h.tree.borrow_mut() = progress_dialog("Moving", &["holiday.jpg"], false);
    assert_eq!(rig.run("press #2"), "ok");
    assert_eq!(rig.run("press #1"), STALE, "OK may answer something else now");
}

#[test]
fn a_running_dialog_that_asks_or_offers_something_else_is_another_one() {
    let was = || progress_dialog("Moving", &["holiday.jpg"], true);
    let mut asks = progress_dialog("Moving", &["Delete 3 files?"], true);
    for (why, is) in [
        ("it asks", asks.clone()),
        ("another title", progress_dialog("Erase disk", &["holiday.jpg"], true)),
        ("another button", {
            let mut d = was();
            d[0].children.push(button("Replace", [300, 300, 60, 20]));
            d
        }),
        ("done", progress_dialog("Moving", &["Restart to finish"], false)),
    ] {
        let mut rig = Rig::showing(Mode::Background, was());
        *rig.h.tree.borrow_mut() = is;
        assert_eq!(rig.run("press #1"), STALE, "{why}");
    }
    // A number in a question counts, with a progress bar and without.
    let mut rig = Rig::showing(Mode::Background, asks.clone());
    asks[0].children[0].title = Some("Delete 300 files?".into());
    *rig.h.tree.borrow_mut() = asks;
    assert_eq!(rig.run("press #1"), STALE);
    let mut rig = Rig::showing(Mode::Background, dialog("Files", &["Report 12 will be deleted"]));
    *rig.h.tree.borrow_mut() = dialog("Files", &["Report 13 will be deleted"]);
    assert_eq!(rig.run("press #1"), STALE);
}

#[test]
fn two_controls_that_look_the_same_in_one_place_are_not_guessed_between() {
    let go = || button("Go", [10, 10, 60, 20]);
    let mut rig = Rig::showing(Mode::Drive, vec![go()]);
    rig.h.tree.borrow_mut().push(go());
    assert!(rig.run("press #1").starts_with("ambiguous_element"));
    assert!(rig.h.acted.borrow().is_empty());
    // Two when it was planned, one now: which one it was is not known.
    let mut rig = Rig::showing(Mode::Drive, vec![go(), go()]);
    rig.h.tree.borrow_mut().pop();
    assert!(rig.run("press #1").starts_with("ambiguous_element"));
    // The same name elsewhere is another control, and one drawn inside its
    // twin is one control.
    let nested = AxNode {
        children: vec![go()],
        ..go()
    };
    let mut rig = Rig::showing(Mode::Drive, vec![nested, button("Go", [10, 60, 60, 20])]);
    assert_eq!(rig.run("press #1"), "ok");
}

#[test]
fn a_field_the_user_changed_is_not_typed_into() {
    let at = [10, 10, 200, 20];
    let mut rig = Rig::showing(Mode::Background, vec![field("Name", "Ada", at)]);
    *rig.h.tree.borrow_mut() = vec![field("Name", "Ada Lovelace", at)];
    assert_eq!(rig.run(r#"type #1 " x""#), STALE);
    assert!(rig.h.acted.borrow().is_empty());
    // Other line ends are not a change, and a field that no longer says what
    // it holds proves nothing.
    let mut rig = Rig::showing(Mode::Background, vec![field("Note", "a\nb", at)]);
    for now in ["a\r\nb\r", ""] {
        *rig.h.tree.borrow_mut() = vec![field("Note", now, at)];
        assert_eq!(rig.run(r#"type #1 "x""#), "ok", "{now:?}");
    }
}

#[test]
fn a_field_the_task_itself_fills_is_typed_into_again() {
    let at = |y| [10, y, 200, 20];
    let mut rig = Rig::showing(
        Mode::Background,
        vec![field("From", "", at(10)), field("To", "", at(40))],
    );
    assert_eq!(rig.run(r#"type #1 "Paris""#), "ok");
    // The app tidies what was typed. The user fills the other field.
    *rig.h.tree.borrow_mut() = vec![field("From", "PARIS (CDG)", at(10)), field("To", "Rome", at(40))];
    assert_eq!(rig.run(r#"type #1 ", France""#), "ok");
    assert_eq!(rig.run(r#"type #2 "Oslo""#), STALE);
    // After a press of its own, any field may have changed because of it.
    rig.h.tree.borrow_mut().push(button("Swap", at(70)));
    let n = n_of(&rig.capture(), "Swap");
    assert_eq!(rig.run_on(2, "t2", &[&format!("press #{n}")]), ["ok"]);
    rig.h.tree.borrow_mut()[1].value = Some("PARIS (CDG)".into());
    assert_eq!(rig.run_on(2, "t2", &[r#"type #2 "!""#]), ["ok"]);
}

fn focused(n: AxNode) -> AxNode {
    AxNode { focused: true, ..n }
}

#[test]
fn keys_planned_on_one_field_do_not_go_to_another() {
    let (a, b) = ([10, 10, 200, 20], [10, 40, 200, 20]);
    let to_alice = || vec![focused(field("Message Alice", "", a)), field("Search", "", b)];
    for (name, now) in [
        (
            "another field",
            vec![field("Message Alice", "", a), focused(field("Search", "", b))],
        ),
        (
            "another chat",
            vec![focused(field("Message Bob", "", a)), field("Search", "", b)],
        ),
    ] {
        for line in [r#"type "hi""#, "press return"] {
            let mut rig = Rig::showing(Mode::Background, to_alice());
            *rig.h.tree.borrow_mut() = now.clone();
            assert_eq!(rig.run(line), STALE, "{name}: {line}");
            assert!(rig.posted().is_empty());
            // A shortcut is for the app, whatever has focus.
            assert_eq!(rig.run("press control+s"), "ok");
        }
    }
    // A field with no name is told by its place.
    let mut rig = Rig::showing(Mode::Background, vec![focused(field("", "", a)), field("", "", b)]);
    *rig.h.tree.borrow_mut() = vec![field("", "", a), focused(field("", "", b))];
    assert_eq!(rig.run(r#"type "hi""#), STALE);
}

#[test]
fn a_field_without_a_name_is_not_told_by_the_page_title_around_it() {
    let (a, b) = ([10, 10, 200, 20], [10, 40, 200, 20]);
    let page = |title: &str, at| {
        vec![node(
            "document",
            title,
            [0, 0, 600, 400],
            vec![focused(field("", "", at))],
        )]
    };
    let mut rig = Rig::showing(Mode::Background, page("Chat", a));
    *rig.h.tree.borrow_mut() = page("Bob says hi", a);
    assert_eq!(rig.run(r#"type "hi""#), "ok", "the title alternates");
    // Another place under the same title is another field.
    let mut rig = Rig::showing(Mode::Background, page("Chat", a));
    *rig.h.tree.borrow_mut() = page("Chat", b);
    assert_eq!(rig.run(r#"type "hi""#), STALE);
}

#[test]
fn focus_the_task_moved_itself_or_that_only_reads_differently_takes_the_keys() {
    let (a, b) = ([10, 10, 200, 20], [10, 40, 200, 20]);
    // Its own click or Tab moved focus.
    let mut rig = Rig::showing(
        Mode::Background,
        vec![focused(field("From", "", a)), field("To", "", b)],
    );
    assert_eq!(rig.run("press tab"), "ok");
    *rig.h.tree.borrow_mut() = vec![field("From", "", a), focused(field("To", "", b))];
    assert_eq!(rig.run(r#"type "Rome""#), "ok");
    // A name that counts, or gets the star of an unsaved text; a page that
    // scrolled; no focus reported at all.
    for now in [
        vec![focused(node("document", "*Notes - 12:01", a, vec![]))],
        vec![focused(node("document", "Notes - 12:00", b, vec![]))],
        vec![node("document", "Notes - 12:00", a, vec![])],
    ] {
        let mut rig = Rig::showing(
            Mode::Background,
            vec![focused(node("document", "Notes - 12:00", a, vec![]))],
        );
        *rig.h.tree.borrow_mut() = now;
        assert_eq!(rig.run(r#"type "hi""#), "ok");
    }
}

#[test]
fn nothing_planned_before_the_window_went_away_runs_after_it() {
    let mut rig = Rig::showing(Mode::Drive, vec![button("Go", [0, 0, 40, 20])]);
    assert_eq!(rig.run("hold shift"), "ok");
    rig.h.windows.borrow_mut()[0].on_screen = false;
    assert!(!rig.c.capture_once().unwrap());
    let state = rig.sent().pop().unwrap().1;
    assert_eq!(
        (&state["held"], state["frames_held"].is_string()),
        (&json!([]), true),
        "nothing stays held down with no picture to watch it on"
    );
    rig.h.windows.borrow_mut()[0].on_screen = true;
    let before = rig.posted().len();
    for line in ["click 200 200", "press #1", "press return", r#"type "x""#, "press f5"] {
        assert_eq!(rig.run(line), STALE, "{line}");
    }
    assert_eq!(rig.posted().len(), before);
    assert_eq!(rig.run("release shift"), "ok", "letting go is always allowed");
    assert_eq!(rig.run("release all"), "ok");
    // Back with the same page: the same table, right again.
    let sent = rig.capture();
    let table = &sent.iter().rfind(|(k, _)| k == "ax.elements").unwrap().1;
    assert_eq!((&table["table"], &table["unchanged"]), (&json!("t1"), &json!(true)));
    assert_eq!(rig.run_on(2, "t1", &["click 200 200", "press #1"]), ["ok", "ok"]);
}

#[test]
fn a_full_page_never_costs_a_dialog_or_a_menu_its_controls() {
    let mut tree: Vec<AxNode> = (0..200).map(|i| button("Row", [0, 4 * i, 40, 4])).collect();
    tree.extend(dialog("Save changes?", &["You have edits."]));
    tree.push(node("menuitem", "Rename", [600, 780, 80, 20], vec![]));
    let mut rig = Rig::showing(Mode::Background, vec![]);
    *rig.h.tree.borrow_mut() = tree;
    let sent = rig.capture();
    let table = &sent.last().unwrap().1;
    let all = table["elements"].as_array().unwrap();
    assert_eq!(all.len(), 150);
    for title in ["OK", "New name", "Rename"] {
        n_of(&sent, title);
    }
    let ys: Vec<i64> = all.iter().map(|e| e["y"].as_i64().unwrap()).collect();
    assert!(ys.is_sorted(), "still in reading order");
    assert_eq!(table["truncated"], json!(true));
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
        assert_eq!(rig.run("click 200 200"), STALE);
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
