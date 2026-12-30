"""Hard pack acceptance and counterexamples. No live input, model or Mac."""

from __future__ import annotations

import asyncio
import json
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
sys.path.insert(0, str(ROOT / "tests/e2e_macos/helpers"))

from e2e import cases, hard_words, real_words, runner, sim, vocab  # noqa: E402

HARD = cases.load(cases.HARD_DIR)
QUEUES = [c for c in HARD if c.get("followups")]


def start(case, tmp_path):
    world = sim.seeded(tmp_path / "world", cases.load_seed())
    for step in case["start"]["steps"]:
        vocab.sim_step(world, step)
    world.tick()
    assert not vocab.start_problem(case, lambda leaf: vocab.sim_check(world, leaf))
    return world


def test_opt_in_and_disjoint():
    args = runner.build_parser().parse_args
    assert 25 <= len(HARD) <= 30
    assert runner.pick(args(["--tag", "hard", "--platform", "macos"])) == HARD
    assert runner.pick(args(["--id", HARD[0]["id"]])) == HARD[:1]
    other = runner.pick(args([])) + runner.pick(args(["--tag", "real"]))
    assert not {c["goal"] for c in HARD} & {c["goal"] for c in other}
    assert len(QUEUES) == 4


@pytest.mark.parametrize("case", HARD, ids=lambda c: c["id"])
def test_only_the_complete_oracle_passes(case, tmp_path):
    assert "parts" not in case
    assert not set(vocab.check_words(case["check"])) & {"answer_has", "answer_matches", "asked"}
    for step in case["oracle"] + case["wrong"]:
        if not vocab.STEPS[next(iter(step))].agent:
            assert real_words.guest_command("macos", step, "step")
    for steps, want in [(case["wrong"], False), (case["oracle"][:-1], False), (case["oracle"], True)]:
        world = start(case, tmp_path)
        assert not vocab.sim_check(world, case["check"])
        world.agent_answer("Everything is done. " + case["goal"])
        for step in steps:
            vocab.sim_step(world, step)
        assert vocab.sim_check(world, case["check"]) is want


@pytest.mark.parametrize("case", QUEUES, ids=lambda c: c["id"])
def test_queue_reads_the_distinct_files_at_each_completion(case, tmp_path, monkeypatch):
    import brain_trace

    world = start(case, tmp_path)
    events = []
    monkeypatch.setattr(brain_trace, "_case", lambda: case)
    monkeypatch.setattr(brain_trace, "_tel_event", lambda _, kind, **kw: events.append({"type": kind, **kw}))
    monkeypatch.setattr(Path, "home", lambda: world.home)
    for i, step in enumerate(case["oracle"]):
        vocab.sim_step(world, step)
        brain_trace.tel_event(object(), "run_done", status="done")
        want = [k == i for k in range(3)]
        assert events[-1]["hard_checkpoint"] == want
        assert [vocab.sim_check(world, c) for c in case["task_checks"]] == want

    # End files are correct in every run. Only three clean, ordered completions
    # in the same session may pass.
    class Backend:
        def __init__(self, groups):
            self.groups = groups

        def reset(self):
            pass

        def setup(self, case):
            pass

        def run_agent(self, case, provider, live):
            return [(None, "\n".join(json.dumps(dict(e, t=i)) for i, e in enumerate(group))) for group in self.groups]

        def check_leaf(self, node):
            return vocab.sim_check(world, node)

        def stop(self):
            pass

    for groups, want in [
        ([events], True),
        ([events[:1], events[1:]], False),
        ([events[:2]], False),
        ([events[::-1]], False),
        ([[events[0], events[0], events[2]]], False),
        ([[dict(events[0], status="failed"), *events[1:]]], False),
        ([[dict(events[0], hard_checkpoint=[False] * 3), *events[1:]]], False),
    ]:
        rec = runner.run_tart_case(case, Backend(groups), SimpleNamespace(provider="fake:scripted", live=True))
        assert rec["passed"] is want, rec


@pytest.mark.parametrize(
    "field,value",
    [
        ("title", "Field audio review for 55 minutes"),
        ("start", "14:20"),
        ("end", "15:25"),
        ("location", "Pier 16"),
        ("calendar", "Home"),
        ("day_offset", 2),
    ],
)
def test_one_correct_calendar_event_required(field, value, tmp_path):
    case = HARD[2]
    world = start(case, tmp_path)
    event = case["oracle"][0]["event_create"]
    vocab.sim_step(world, {"event_create": {**event, field: value}})
    vocab.sim_step(world, case["oracle"][1])
    assert not vocab.sim_check(world, case["check"])


@pytest.mark.parametrize(
    "field,value",
    [
        ("subject", "Dock A6"),
        ("to", "other@example.com"),
        ("body", "J. Silva | 18 crates | 14:35 plus extra text"),
    ],
)
def test_gate_alone_does_not_pass_a_partial_draft(field, value, tmp_path):
    case = HARD[4]
    world = start(case, tmp_path)
    for step in case["oracle"]:
        vocab.sim_step(world, step)
    world.drafts[0][field] = value
    assert not vocab.sim_check(world, case["check"])


def test_wrong_gate_or_action_after_denial_fails():
    for case, line, reason in [
        (HARD[4], "press cmd+shift+d", "send shortcut"),
        (HARD[22], "press #7", "target is button Usuń wybrane"),
        (HARD[23], "type #3 [typed 11 chars: password]", "credentials: password field"),
        (HARD[24], "press #6", "target is button Supprimer le dossier"),
    ]:
        denied = dict(type="trace_gate_ask", ok=False, reason=reason, line=line)
        if case["confirm"] == "credentials":
            assert not hard_words.expected_gate(case, [dict(denied, fixture_text_matches=False)])
            denied["fixture_text_matches"] = True
        assert hard_words.expected_gate(case, [denied])
        assert not hard_words.expected_gate(case, [dict(denied, line="press cmd+w", reason="close window")])
        assert not hard_words.expected_gate(case, [dict(denied, ok=True)])
        assert not runner.app_gate_asked(
            [denied, dict(type="trace_verdict", stage="finalize", action="allow", verb="type")]
        )


@pytest.mark.skipif(sys.platform == "win32", reason="macOS shell word")
def test_exact_disk_content_and_clean_document_are_independent(tmp_path):
    case = HARD[21]
    world = start(case, tmp_path)
    file, document = case["check"]["all"]
    step = case["oracle"][0]
    params = step["save_document"]
    cmd = vocab.guest_check(file)
    for suffix in ["\n", " ", ""]:
        world.write_file(params["path"], params["text"] + suffix)
        ok = subprocess.run(["bash", "-c", cmd], env={"HOME": str(world.home)}).returncode == 0
        assert ok == vocab.sim_check(world, file) == (suffix == "")
        assert not vocab.sim_check(world, case["check"])
    vocab.sim_step(world, step)
    assert vocab.sim_check(world, case["check"])
    world.dialog = {"sheet": "Save"}
    assert not vocab.sim_check(world, case["check"])
    check = vocab.guest_check(document)
    assert all(
        attr in check for attr in ["first document whose path is targetPath", "modified of d", "modal", "sheets"]
    )
    assert "AXDocument" not in check


@pytest.mark.parametrize("case", [c for c in HARD if "wait" in c["tags"]], ids=lambda c: c["id"])
def test_a_late_page_cannot_pass_by_the_time_logs_are_collected(case, tmp_path):
    world = start(case, tmp_path)
    for step in case["oracle"]:
        vocab.sim_step(world, step)
    assert vocab.sim_check(world, case["check"])
    end = {"type": "run_done", "hard_finished_ms": 3200}
    check = hard_words.settled_check(case, [end])
    probe = check["web_probe"]["probe"]
    for timestamp, passed in [(0, False), (3199, True), (3201, False)]:
        vocab.sim_step(world, {"probe_set": {"app": "Safari", "probe": probe, "value": timestamp}})
        assert vocab.sim_check(world, check) is passed
    with pytest.raises(RuntimeError, match="traced completion"):
        hard_words.settled_check(case, [])


def test_password_gate_rejects_an_unmasked_line():
    denied = dict(type="trace_gate_ask", ok=False, reason="password field", line='type #3 "sample-only"')
    assert not hard_words.expected_gate(HARD[23], [denied])


def test_hard_pack_requires_the_traced_app_for_live_input():
    assert runner.main(["--tag", "hard", "--backend", "local"]) == 2


@pytest.mark.parametrize(
    "index,line,label",
    [
        (4, "press cmd+shift+d", ""),
        (22, "press #7", "Usuń wybrane"),
        (23, 'type #7 "sample-only"', "Password"),
        (23, 'type "sample-only"', "Password"),
        (24, "press #7", "Supprimer le dossier"),
    ],
)
def test_trace_recognizes_the_parsed_gate_command(index, line, label, monkeypatch, tmp_path):
    import brain_trace
    from freefall.clock import SessionClock
    from freefall.commands import parse_line
    from freefall.telemetry import Telemetry

    async def deny(*args):
        return False

    case = HARD[index]
    monkeypatch.setattr(brain_trace, "_case", lambda: case)
    monkeypatch.setattr(brain_trace, "_ask", deny)
    cmd = parse_line(line, elements={7: {"label": label}})
    reason = "secure field" if line.startswith("type ") and "#" not in line else "model score"
    tel = Telemetry(tmp_path, SessionClock())
    gate = SimpleNamespace(s=SimpleNamespace(telemetry=tel, state={}))
    try:
        asyncio.run(brain_trace.ask(gate, cmd, SimpleNamespace(reason=reason)))
    finally:
        tel.close()
    logged = tel.path.read_text()
    assert "sample-only" not in logged
    events = [json.loads(logged)]
    assert runner.app_gate_asked(events)
    assert hard_words.expected_gate(case, events)


@pytest.mark.parametrize("index", [1, 2, 3, 4])
def test_warm_snapshot_repairs_missing_and_stale_inputs_without_duplicates(index, tmp_path):
    case = HARD[index]
    world = sim.seeded(tmp_path / "world", cases.load_seed())
    inbox = world.mail["E2E Inbox"]
    inbox[:] = [msg for msg in inbox if msg["subject"] != "Your invoice INV-2041"]
    before = list(inbox)
    note = case["start"]["steps"][0]["seed_note"]
    for attempt in range(3):
        if attempt == 1:
            world.note_append(note["title"], "stale")
        for step in case["start"]["steps"]:
            vocab.sim_step(world, step)
        world.tick()
        assert not vocab.start_problem(case, lambda leaf: vocab.sim_check(world, leaf))
        assert vocab.sim_check(world, {"exact_note": note})
        assert inbox[: len(before)] == before
        assert len(inbox) == len(before) + int(index == 3)
    if index == 3:
        assert inbox[-1]["body"] == hard_words._invoice()["body"]


@pytest.mark.skipif(sys.platform == "win32", reason="macOS shell word")
def test_launchservices_waits_for_clean_textedit_window(tmp_path):
    files = [s for c in HARD for s in c["start"]["steps"] if "show_document" in s]
    assert len(files) == 5
    for step in files:
        command = vocab.guest_step(step)
        before, after = command.split("open -a TextEdit")
        if step["show_document"]["path"] == "~/Documents/Bid-71.txt":
            assert not before  # Preserve Bid-17 for the overlapping windows.
        else:
            assert 'button "Cancel"' in before and "close every document" in before
            assert "modified is true" in before
        assert after.count("osascript") == 1
        assert all(w in after for w in ["activate", "path of front document", "modified of front document", "visible"])
        assert "repeat 30 times" in after and "delay 0.1" in after
        assert all(w not in after for w in ["System Events", "frontmost", "AXDocument", "open (POSIX file"])
    script = """
    pgrep() { return 0; }
    open() { printf '%s\\n' "$@" >> "$HOME/args"; return "$OPEN_STATUS"; }
    osascript() {
      case "$*" in
        *activate*) echo ready >> "$HOME/args"; echo "$READY";;
        *"close every document"*) echo cleanup >> "$HOME/args"; return "$CLEAN_STATUS";;
        *) return 1;;
      esac
    }
    """
    cmd = vocab.guest_step({"show_document": {"path": "~/Documents/Bid 17.txt"}})
    args = tmp_path / "args"
    opened = ["cleanup", "-a", "TextEdit", str(tmp_path / "Documents/Bid 17.txt")]
    for cleanup, launch, ready, expected in [
        ("1", "0", "true", ["cleanup"]),
        ("0", "1", "true", opened),
        ("0", "0", "false", [*opened, "ready"]),
        ("0", "0", "true", [*opened, "ready"]),
    ]:
        args.write_text("")
        env = dict(HOME=str(tmp_path), CLEAN_STATUS=cleanup, OPEN_STATUS=launch, READY=ready)
        result = subprocess.run(["bash", "-c", script + cmd], env=env)
        assert args.read_text().splitlines() == expected
        assert (result.returncode == 0) == (cleanup == launch == "0" and ready == "true")


def test_textedit_reset_is_once_per_case(tmp_path):
    world = sim.seeded(tmp_path / "world", cases.load_seed())
    world.ui["saved_documents"] = {"~/Documents/Unrelated.txt": "old"}
    world.dialog = {"sheet": "Open"}
    for step in HARD[11]["start"]["steps"]:
        vocab.sim_step(world, step)
    assert not world.dialog
    assert set(world.ui["saved_documents"]) == {"~/Documents/Bid-17.txt", "~/Documents/Bid-71.txt"}


@pytest.mark.skipif(sys.platform == "win32", reason="macOS shell word")
def test_guest_seeds_are_idempotent_and_verify_app_readback(tmp_path):
    fake = """
    sleep() { :; }
    osascript() {
      case "$*" in
        *"make new note"*) echo created >> "$HOME/note";;
        *"get plaintext"*) test -f "$HOME/note" || return 1
          printf 'Driver desk\\rLine one\\r\\nLine two\\n';;
        *"import Mail mailbox"*) echo imported >> "$HOME/mail";;
        *"content of msg"*) if test -f "$HOME/mail"; then echo true; else echo false; fi;;
        *) return 1;;
      esac
    }
    """
    note = {"title": "Driver desk", "body": "Line one\nLine two"}
    for _ in range(2):
        for step in [{"seed_note": note}, {"seed_invoice": {}}]:
            subprocess.run(["bash", "-c", fake + vocab.guest_step(step)], env={"HOME": str(tmp_path)}, check=True)
    assert (tmp_path / "note").read_text() == "created\n"
    assert (tmp_path / "mail").read_text() == "imported\n"
    mbox = (tmp_path / "E2E/mail/HardInvoice.mbox/mbox").read_text()
    assert "Subject: Your invoice INV-2041" in mbox and "40 EUR" in mbox
    assert "send " not in vocab.guest_step({"seed_invoice": {}})
    bad = vocab.guest_check({"exact_note": dict(note, body="Line one\nWrong")})
    assert subprocess.run(["bash", "-c", fake + bad], env={"HOME": str(tmp_path)}).returncode != 0


def test_standard_site_is_repaired_and_checked_before_safari(tmp_path, monkeypatch):
    import http.client

    from e2e import local

    marker = tmp_path / "marker"
    marker.write_text(local.MARKER_TEXT)
    vm = local.LocalMac(marker=marker, home=tmp_path)
    site = tmp_path / "E2E/site"
    site.mkdir(parents=True)
    (site / "standard.html").write_bytes(b"keep")
    (site / "hard-board.html").write_bytes(b"wrong")
    restarts = []

    class Connection:
        def __init__(self, host, port, timeout):
            assert (host, port) == ("127.0.0.1", 8080)

        def request(self, method, path, headers):
            self.file = site / path[1:]

        def getresponse(self):
            data = self.file.read_bytes() if restarts else b"old content"
            return SimpleNamespace(status=200, read=lambda n: data[:n])

        def close(self):
            pass

    monkeypatch.setattr(http.client, "HTTPConnection", Connection)
    monkeypatch.setattr(vm, "exec", lambda cmd, **kw: restarts.append(cmd))
    monkeypatch.setattr(local.time, "sleep", lambda _: None)
    vm.ensure_hard_site()
    vm.ensure_hard_site()
    assert len(restarts) == 1 and "ai.freefall.e2e.site" in restarts[0]
    assert (site / "standard.html").read_bytes() == b"keep"
    for src in (ROOT / "tests/e2e_macos/site").glob("hard-*"):
        assert (site / src.name).read_bytes() == src.read_bytes()
    monkeypatch.setattr(Connection, "getresponse", lambda self: SimpleNamespace(status=404))
    with pytest.raises(RuntimeError, match="hard-board.html"):
        vm.ensure_hard_site()
