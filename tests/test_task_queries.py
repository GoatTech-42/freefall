"""Task reads should skip unrelated history, and writes stay atomic."""

import sqlite3
import threading
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing

import pytest

from freefall.tasks import TaskStore


def test_session_notes_skip_unrelated_tasks():
    with closing(TaskStore()) as store:
        first = store.add("first")
        second = store.add("second")
        store.note_for(first.id, "first")
        for i in range(2000):
            store.note_for(second.id, str(i))
        store.note_for(None, "unassigned")

        # Interrupt a full scan well before it can visit all 2,000 unrelated rows.
        store.db.set_progress_handler(lambda: 1, 1000)
        assert store.notes(first.id) == ["first"]
        assert store.notes(second.id) == [str(i) for i in range(1990, 2000)]
        assert store.notes(second.id + 1) == []
        assert store.notes(limit=3) == ["1998", "1999", "unassigned"]


def test_summary_fetches_only_unfinished_tasks_in_id_order(tmp_path):
    with closing(TaskStore(tmp_path / "tasks.sqlite")) as store:
        finished = store.add("finished")
        queued = store.add("waiting")
        active = store.add("current", activate=True)
        store.done(finished.id)
        fetched = []

        def record_row(cursor, row):
            fetched.append(row)
            return row

        store.db.row_factory = record_row
        assert store.summary() == f"#{queued.id} [queued] waiting\n#{active.id} [active] current"
        assert len(fetched) == 2

        store.done(queued.id)
        store.done(active.id)
        fetched.clear()
        assert store.summary() == "none"
        assert not fetched


def test_failed_activation_cannot_queue_the_active_task(tmp_path):
    path = tmp_path / "tasks.sqlite"
    with closing(TaskStore(path)) as store:
        first = store.add("first")
        second = store.add("second")
        store.db.execute("""
            CREATE TRIGGER reject_activation BEFORE UPDATE OF status ON tasks
            WHEN NEW.status = 'active'
            BEGIN SELECT RAISE(ABORT, 'activation failed'); END
        """)
        with pytest.raises(sqlite3.IntegrityError, match="activation failed"):
            store.activate(second.id)
        store.note("still belongs to the first task")

    with closing(TaskStore(path)) as store:
        assert store.active() == first
        assert store.get(second.id) == second
        assert store.notes(first.id) == ["still belongs to the first task"]


@pytest.mark.parametrize("operation", ["add", "activate", "done"])
def test_failed_history_insert_rolls_back_the_task_change(tmp_path, operation):
    path = tmp_path / "tasks.sqlite"
    with closing(TaskStore(path)) as store:
        first = store.add("first")
        second = store.add("second")
        before = store.list()
        store.db.execute("""
            CREATE TRIGGER reject_history BEFORE INSERT ON history
            BEGIN SELECT RAISE(ABORT, 'history write failed'); END
        """)
        with pytest.raises(sqlite3.IntegrityError, match="history write failed"):
            match operation:
                case "add":
                    store.add("third", activate=True)
                case "activate":
                    store.activate(second.id)
                case "done":
                    store.done(first.id)
        assert not store.db.in_transaction

    with closing(TaskStore(path)) as store:
        assert store.list() == before


def test_concurrent_adds_return_the_status_sqlite_stored(tmp_path):
    """Public #3657: two adds on one database at once both answered "active"
    while SQLite kept one of them queued. The first writer pauses right after
    it looked for an active task; the second writer starts its add then."""
    path = tmp_path / "tasks.sqlite"
    TaskStore(path).close()  # tables first, so neither writer creates them mid-race
    first_looked = threading.Event()
    second_started = threading.Event()

    class PausedAfterLookup(TaskStore):
        def active(self):
            found = super().active()
            if not first_looked.is_set():
                first_looked.set()
                assert second_started.wait(5), "the second add never started"
            return found

    def first_add():
        with closing(PausedAfterLookup(path)) as store:
            task = store.add("first")
            assert not store.db.in_transaction
            return task

    with ThreadPoolExecutor(max_workers=1) as pool, closing(TaskStore(path)) as second_store:
        pending = pool.submit(first_add)
        assert first_looked.wait(5), "the first add never looked for an active task"
        # The second add's first transaction statement releases the first writer:
        # with the lock taken up front it then waits for the first add to commit.
        second_store.db.set_trace_callback(lambda sql: sql.startswith("BEGIN") and second_started.set())
        try:
            second = second_store.add("second")
        finally:
            second_started.set()
        first = pending.result(timeout=10)
        assert not second_store.db.in_transaction

    with closing(TaskStore(path)) as reader:
        stored = {task.id: task for task in reader.list()}
        assert stored == {first.id: first, second.id: second}
        assert [task.status for task in stored.values()].count("active") == 1
        assert (first.status, second.status) == ("active", "queued")
        assert reader.db.execute("SELECT task_id, kind FROM history ORDER BY id").fetchall() == [
            (first.id, "task_add"),
            (second.id, "task_add"),
        ]


def test_add_that_cannot_take_the_write_lock_leaves_nothing_behind(tmp_path):
    path = tmp_path / "tasks.sqlite"
    with closing(TaskStore(path)) as store, closing(sqlite3.connect(path, isolation_level=None)) as other:
        store.db.execute("PRAGMA busy_timeout = 50")
        other.execute("BEGIN IMMEDIATE")
        with pytest.raises(sqlite3.OperationalError, match="locked"):
            store.add("blocked")
        assert not store.db.in_transaction
        other.execute("ROLLBACK")

        assert store.list() == []
        task = store.add("after the lock is free")
        assert store.list() == [task]
        assert task.status == "active"


def test_add_inside_an_open_transaction_still_commits(tmp_path):
    """A write left uncommitted on the connection must not make add fail:
    add joins that transaction and commits it, as it did before #3657."""
    path = tmp_path / "tasks.sqlite"
    with closing(TaskStore(path)) as store:
        store.db.execute("INSERT INTO notes (task_id, text, created) VALUES (NULL, 'pending', 0)")
        assert store.db.in_transaction
        task = store.add("first")
        assert not store.db.in_transaction
    with closing(TaskStore(path)) as reader:
        assert reader.list() == [task]
        assert reader.notes() == ["pending"]
