"""r21-R p3 real-402 (candidate 0c1c42e3): "Added a reminder to call mum ...
at <time>" was taken as done while reminder_exists (tomorrow, 09:00)
failed: done_state had rules for an undated reminder and a wrong day, none
for the time (done_state.reminder_wrong_time).

Fake provider; no screen, model or input.
"""

import datetime

from freefall.brain import done_state

TASK = "remind me to call mum tomorrow at 9 am"


def test_the_asked_time():
    assert done_state.asked_time(TASK) == (9, 0)
    assert done_state.asked_time("remind me at 9:30pm to stretch") == (21, 30)
    assert done_state.asked_time("remind me at 21:30 to stretch") == (21, 30)
    assert done_state.asked_time("remind me at noon to eat") == (12, 0)
    assert done_state.asked_time("remind me tomorrow to call mum") is None
    assert done_state.asked_time("remind me at 9 am and at 5 pm") is None  # two times: not judged


# A space before PM read "at 9:30 PM" as 9:30 AM: the 24-hour "at H:MM"
# alternative took "at 9:30" first (public issue #3642).
def test_a_space_before_pm_does_not_reverse_the_reminder_check():
    task = "remind me to call mum tomorrow at 9:30 PM"
    morning = {"role": "AXCell", "label": "Incomplete, call mum, Reminders, Tomorrow at 9:30 AM"}
    evening = {"role": "AXCell", "label": "Incomplete, call mum, Reminders, Tomorrow at 9:30 PM"}
    assert done_state.against_task(task, [morning]) == "the reminder shows another time than 9:30 PM"
    assert done_state.against_task(task, [evening]) is None


def test_midnight_and_two_distinct_times_with_minutes():
    assert done_state.asked_time("remind me at 12:15 a.m. to stretch") == (0, 15)
    assert done_state.asked_time("remind me at 12:15 PM to stretch") == (12, 15)
    assert done_state.asked_time("remind me at 9:30 am and at 9:30 pm") is None


def test_at_with_minutes_and_a_period_or_none():
    assert done_state.asked_time("remind me at 21:30 to stretch") == (21, 30)
    assert done_state.asked_time("remind me at 14:30 to stretch") == (14, 30)
    assert done_state.asked_time("remind me at 9:30 to stretch") == (9, 30)
    assert done_state.asked_time("remind me at 9:30pm to stretch") == (21, 30)
    assert done_state.asked_time("remind me at 9:30 PM to stretch") == (21, 30)
    assert done_state.asked_time("remind me at 9:30 p.m. to stretch") == (21, 30)
    assert done_state.asked_time("remind me at 9:30 a.m. to stretch") == (9, 30)
    # "at" inside a word is not "at": the AM/PM time alone is read.
    assert done_state.asked_time("remind me to chat 9:30 PM") == (21, 30)


def test_another_time_is_refused():
    row = {"role": "AXCell", "label": "Incomplete, call mum, Reminders, Tomorrow at 10:00 AM"}
    why = done_state.reminder_wrong_time(TASK, [row])
    assert why == "the reminder shows another time than 9:00 AM"
    assert done_state.against_task(TASK, [row]) == why
    assert done_state.feedback(why).startswith(f"You wrote done, but the app does not show it: {why}.")
    field = {"role": "AXTextField", "placeholder": "Add Time", "value": "9:00 PM"}
    assert done_state.reminder_wrong_time(TASK, [field]) == why


def test_the_asked_time_or_no_time_shown_is_not_refused():
    ok = {"role": "AXCell", "label": "Incomplete, call mum, Reminders, Tomorrow at 9:00 AM"}
    assert done_state.reminder_wrong_time(TASK, [ok]) is None
    # The title is never read as a time (real-402: titled "9:00 AM").
    assert (
        done_state.reminder_wrong_time(
            "remind me to stretch at 5 pm", [{"role": "AXCell", "label": "Incomplete, 9:00 AM, Tomorrow"}]
        )
        is None
    )
    assert done_state.reminder_wrong_time(TASK, [{"role": "AXCell", "label": "Incomplete, call mum, Tomorrow"}]) is None
    popover = {"role": "AXCell", "label": "Incomplete, call mum, Tomorrow at 10:00 AM", "dialog": "Suggestions"}
    assert done_state.reminder_wrong_time(TASK, [popover]) is None
    assert (
        done_state.reminder_wrong_time(TASK, [ok, {"role": "AXCell", "label": "Incomplete, gym, Today at 6:00 PM"}])
        is None
    )


def reminder(title, when):
    return {"role": "AXCell", "label": f"Incomplete, {title}, Reminders, {when}"}


def test_another_reminders_time_does_not_clear_the_asked_one():
    # Public #3619: an unrelated 9 AM reminder hid the asked one at 10 AM.
    late = reminder("Call mum", "Tomorrow at 10:00 AM")
    gym = reminder("Gym", "Tomorrow at 9:00 AM")
    why = "the reminder shows another time than 9:00 AM"
    assert done_state.against_task(TASK, [late]) == why
    assert done_state.against_task(TASK, [late, gym]) == why
    assert done_state.against_task(TASK, [gym, late]) == why
    # The same title at 9 AM on another day is another reminder.
    assert done_state.reminder_wrong_time(TASK, [reminder("Call mom", "Today at 9:00 AM"), late]) == why
    # No day asked: every row titled with the task's words is the asked reminder.
    task = "remind me to call mum at 9 am"
    assert done_state.reminder_wrong_time(task, [late, reminder("Gym", "Today at 9:00 AM")]) == why
    # Weekday rows are read against the day it runs (Monday: Tuesday is tomorrow).
    monday = datetime.date(2026, 12, 28)
    rows = [reminder("Call mum", "Tuesday at 10:00 AM"), reminder("Gym", "Tuesday at 9:00 AM")]
    assert done_state.reminder_wrong_time(TASK, rows, today=monday) == why


def test_the_asked_reminder_at_the_asked_time_still_stands():
    late, gym = reminder("Call mum", "Tomorrow at 10:00 AM"), reminder("Gym", "Today at 9:00 AM")
    for clear in (
        reminder("Call mum", "Tomorrow at 9:00 AM"),  # one of its rows shows the asked time
        reminder("Call mum", "Tomorrow"),  # one of its rows shows no time
        {"role": "AXTextField", "placeholder": "Add Time", "value": "9:00 AM"},  # its time field agrees
    ):
        assert done_state.against_task(TASK, [late, gym, clear]) is None, clear
    # No title in the task, or no row of the asked reminder: the pooled times decide.
    assert done_state.reminder_wrong_time("remind me at 9 am tomorrow", [late, gym]) is None
    assert done_state.reminder_wrong_time(TASK, [reminder("Call mum", "12/29/26 at 10:00 AM"), gym]) is None
    assert done_state.reminder_wrong_time(TASK, [gym]) is None
