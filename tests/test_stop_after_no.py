"""People say "No, stop!" or "Wait, stop!" when Freefall does the wrong thing,
and "hold on" or "that's enough" while it works."""

import asyncio

import pytest

from freefall.audio.utterance import is_stop, is_wait
from freefall.config import Config
from freefall.server.session import Session

STOPS = "No, stop.|No, no, stop!|Wait, stop!|Wait, no, cancel that.|Hold on, stop.|Just stop.|Stop right now!|"
STOPS += "No stop|No cancel|Non arrête|Espera, para|Non, basta!|Non, arrête !|Attends, arrête.|Nein, stopp!|No, para.|Нет, стоп!|Подожди, стой!|annulla|przestań|עצור|취소|キャンセル"
GOES_ON = "No.|Oh no.|No, stop the timer|Wait, open the stopwatch|Just stop the music|No, type stop|Don't stop.|"
GOES_ON += "No pare.|No parar.|No cancelar.|Não pare.|لا توقف|Stop right now and then|"
GOES_ON += "Non basta|Non fermati|Non annulla|No basta|No para|No cancela|Espera para|Ok, no para|No no para"


@pytest.mark.parametrize("said", STOPS.split("|"))
def test_a_stop_after_no_or_wait_is_a_stop(said):
    assert is_stop(said)


@pytest.mark.parametrize("said", GOES_ON.split("|"))
def test_a_request_or_do_not_stop_is_not(said):
    assert not is_stop(said) and not is_wait(said)


@pytest.mark.parametrize("said", ["Wait.", "Hold on a second", "That's enough!", "Stop typing.", "Okay, wait, wait"])
def test_wait_is_a_stop_only_while_a_task_runs(said):
    assert is_wait(said) and not is_stop(said)


@pytest.mark.parametrize("busy", [True, False])
def test_wait_ends_the_running_task(monkeypatch, busy):
    s = Session(Config())
    did = []

    async def stop():
        did.append("stop")

    async def start(text, **kw):
        did.append(text)

    async def no(*a, **k):
        return False

    monkeypatch.setattr(s, "stop", stop)
    monkeypatch.setattr(s, "start", start)
    monkeypatch.setattr(s, "answers_drive", no)
    monkeypatch.setattr(s, "turn_busy", lambda: busy)
    monkeypatch.setattr(s, "guard_tripped", lambda: False)
    asyncio.run(s.listen(b"", transcript="hold on"))
    assert did == (["stop"] if busy else ["hold on"])
