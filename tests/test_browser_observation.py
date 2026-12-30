import pytest

from freefall.brain.prompt import build_context
from freefall.elements import parse_table
from freefall.types import Frame


@pytest.mark.parametrize("app", ["Safari", "Google Chrome"])
def test_browser_table_preserves_directory_and_control_context(app):
    text = "Directory " + "A" * 52 + " moved upstairs"
    frame = dict(x=1, y=2, w=10, h=10)
    rows = [
        dict(frame, n=1, role="AXStaticText", value=text),
        dict(frame, n=2, role="AXButton", ancestor="Delivery options"),
        dict(frame, n=3, role="AXSecureTextField", ancestor="private", value="secret"),
        dict(frame, n=4, role="AXButton", title="Review", ancestor="Delivery options"),
    ]
    table = parse_table(dict(table="t", frame_seq=1, frame=[800, 600], elements=rows, app=app))
    lines = table.line_map()
    assert text in lines[1]
    assert '#2 button in "Delivery options"' in lines[2]
    assert "private" not in lines[3] and "secret" not in lines[3]
    assert "Review" in lines[4] and "Delivery options" not in lines[4]
    assert "title" not in table.elements[2]

    context = dict(
        task="Read the directory and update the memo",
        frame=Frame(b"", 800, 600, 1.0, seq=1),
        turn=3,
        max_turns=10,
        held="none",
        confirmed=['open "Notes" (ok)', f'open "{app}" (ok)'],
        feedback=[],
        elements=table.lines(),
        elements_app=table.app,
    )
    prompt = build_context(**context)
    assert text in prompt and 'note "' in prompt and "Dock" in prompt
    assert "Dock" not in build_context(**context, guide=True)
    assert "Dock" not in build_context(**{**context, "confirmed": []})
