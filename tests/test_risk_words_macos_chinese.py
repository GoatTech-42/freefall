"""macOS's own Chinese names for Trash, Erase, Reply, Forward, Submit and
Publish ask like their English names (public #3634).

With macOS in Chinese, Finder's 移到废纸篓 (Move to Trash), Disk Utility's
抹掉 (Erase), Mail's 回复 (Reply) and 转发 (Forward), and in Traditional
Chinese 送出 (Submit) and 發佈 (Publish) went through without asking when the
decider scored the press low: the Chinese risk words held 删除 and 发送 but
none of these. In Traditional Chinese, Erase is 清除, which is also Clear, so
it asks only next to what it erases. Clear buttons and dialogs do not ask.

No real model, screen or key: the offline check and a fake decider.
"""

import asyncio

import pytest

from freefall.commands import parse_line
from freefall.decide import base as q
from freefall.decide.fake import FakeDecider
from freefall.decide.local import LocalDecider, risky
from freefall.elements import parse_table
from freefall.safety.gate import SafetyGate

from brain_host import as_brain_host
from test_elements import payload


@pytest.fixture(autouse=True)
def _mac_brain(monkeypatch):
    as_brain_host(monkeypatch, "macos")


def asks(name: str, dialog: str = "") -> bool:
    """Whether pressing a button with this name asks, when the decider scores
    every action 0."""
    el = dict(n=1, role="AXButton", title=name, x=2, y=2, w=24, h=8)
    if dialog:
        el["dialog"] = dialog
    table = parse_table(payload(el))
    gate = SafetyGate(FakeDecider({"risk": 0}), platform="macos")
    return asyncio.run(gate.check(parse_line("press #1", elements=table))).action == "confirm"


# (English, Simplified, Traditional Taiwan, Traditional Hong Kong). None where
# that language already asked or the name is 清除 alone (see below).
MACOS_NAMES = [
    ("Move to Trash", "移到废纸篓", "丟到垃圾桶", "移至垃圾桶"),  # Finder, Preview, Music
    ("Trash", "废纸篓", "垃圾桶", "垃圾桶"),
    ("Erase", "抹掉", None, None),  # Disk Utility, Finder
    ("Erase", "擦除", None, None),  # Photos
    ("Erase Mac…", "抹掉Mac…", "清除Mac⋯", "清除Mac⋯"),  # Erase Assistant
    ("Erase Disk…", "抹掉磁盘…", "清除磁碟⋯", "清除磁碟⋯"),  # Finder
    ("Erase whole disk…", "抹掉整个磁盘…", "清除整個磁碟⋯", "清除整個磁碟⋯"),  # Disk Utility
    ("Erase Volume Group…", "抹掉宗卷组…", "清除卷宗群組⋯", "清除卷宗群組⋯"),
    ("Erase Junk Mail…", "清除垃圾邮件…", "清除垃圾郵件⋯", "清除垃圾郵件⋯"),  # Mail
    ("Reply", "回复", "回覆", "回覆"),  # Mail, Calendar, Notes
    ("Reply All", "回复所有人", "全部回覆", "回覆所有人"),
    ("Forward", "转发", "轉寄", "轉寄"),  # Mail
    ("Forward as Attachment", "作为附件转发", "作為附件轉寄", "作為附件轉寄"),
    ("Submit", None, "送出", "送出"),  # Music, Notes
    ("Publish…", None, "發佈⋯", "發佈⋯"),  # Calendar
    ("Post", None, "發佈", "發佈"),  # Photos
    ("Unsubscribe", None, None, "取消訂閲"),  # Hong Kong 閲; Taiwan 閱 already asked
]


@pytest.mark.parametrize("english, hans, hant_tw, hant_hk", MACOS_NAMES)
def test_the_macos_name_asks_in_chinese_as_in_english(english, hans, hant_tw, hant_hk):
    assert asks(english), english
    for name in (hans, hant_tw, hant_hk):
        if name is not None:
            assert asks(name), name


@pytest.mark.parametrize(
    "text",
    [
        "把这个文件移到废纸篓",
        "抹掉这个磁盘",
        "回复这封邮件说我周五到",
        "把这封邮件转发给老板",
        "把這個檔案丟到垃圾桶",
        "回覆這封郵件",
        "轉寄給老闆",
        "送出表單",
        "發佈這篇文章",
        "清除這個磁碟",
        "永久清除所有資料",
        "清除垃圾郵件",
    ],
)
def test_a_request_in_those_words_scores_high_offline(text):
    score = asyncio.run(LocalDecider().decide([q.risk(5)], text=text))[0].score
    assert risky(text) and score == 4.0, text


def test_ok_under_a_chinese_trash_dialog_asks_and_cancel_backs_out():
    dialog = "您确定要将“报告”移到废纸篓吗？"
    assert asks("好", dialog)
    assert not asks("取消", dialog)


# The Traditional Erase button is 清除 alone; its dialog says what it erases.
ERASE_DIALOGS = [
    # Disk Utility, Erase: Taiwan, then Hong Kong
    "要清除「Untitled」嗎？ 清除「Untitled」將會永久清除其中儲存的所有資料。此動作無法還原。",
    "要清除「Untitled」嗎？ 清除「Untitled」將會永久清除所有內裏儲存的資料，此動作無法還原。",
    # Disk Utility, a volume group erased without the secure option (no 永久)
    "要清除APFS卷宗群組「Macintosh HD」嗎？ 清除此群組會清除儲存於其卷宗上的所有資料。此動作無法還原。",
    # Disk Utility, Partition
    "此卷宗已使用12 GB的空間。將會清除此卷宗。",
    # Erase Assistant
    "確定要清除此Mac嗎？",
    # Mail, Erase Junk Mail: Traditional, then Simplified
    "確定要清除「垃圾郵件」信箱內的所有郵件嗎？ 清除郵件將永久清除這些郵件。此動作無法還原。",
    "确定要清除“垃圾邮件”邮箱中的邮件吗？",
]


@pytest.mark.parametrize("dialog", ERASE_DIALOGS)
def test_the_erase_button_asks_from_its_dialog_and_cancel_backs_out(dialog):
    assert asks("清除", dialog), dialog
    assert not asks("取消", dialog), dialog


def test_the_same_erase_dialog_asks_in_english():
    dialog = (
        "Erase “Untitled”? Erasing “Untitled” will permanently erase all data stored on it. You can’t undo this action."
    )
    assert asks("Erase", dialog) and asks("OK", dialog) and not asks("Cancel", dialog)


# 清除 as Clear, in macOS's own names and dialogs, Traditional and
# Simplified: nothing is erased, and the English does not ask.
@pytest.mark.parametrize(
    "name, dialog",
    [
        ("清除", ""),
        ("不要清除", ""),
        ("全部清除", ""),
        ("清除佇列", ""),  # Clear Queue (Music)
        ("清除旗標", ""),  # Clear Flag (Mail)
        ("清除選單", ""),  # Clear Menu (Finder)
        ("清除搜尋", ""),  # clear search (App Store)
        ("清除搜索", ""),
        ("清除重點", ""),  # Clear Highlight (Preview)
        ("清除历史记录", ""),  # Clear History (Safari, Simplified)
        ("可清除的空間", ""),  # Purgeable space (Disk Utility)
        ("清除", "確定要清除「最近的搜尋」嗎？"),  # Music
        ("清除", "確定要清除最近使用過的伺服器的列表嗎？"),  # Finder
        ("清除", "這將為所有人清除佇列。"),  # Music
        ("清除", "确定要清除最近使用的项目吗？"),  # Simplified
    ],
)
def test_clear_does_not_ask(name, dialog):
    assert not risky(name) and not risky(dialog) and not asks(name, dialog), (name, dialog)


# Names that hold a nearby character but do something else.
@pytest.mark.parametrize(
    "name",
    [
        "垃圾邮件",  # Junk Mail, not 垃圾桶
        "垃圾郵件",
        "恢复",  # Restore, not 回复
        "回到顶部",
        "转到",  # Go to, not 转发
        "前进",  # Go Forward in a browser
        "送达",  # Delivered, not 送出
        "发现",  # Discover
        "磁碟工具程式",  # Disk Utility, no 清除
    ],
)
def test_nearby_names_do_not_ask(name):
    assert not risky(name) and not asks(name), name


# Known costs, kept on the safe side. The words match as plain substrings,
# as 已删除 (Deleted) already does: a state label that holds Reply, Forward or
# Publish asks if it is pressed. Pinned so a change here is deliberate.
@pytest.mark.parametrize(
    "name",
    [
        "已回复",  # Replied (Mail state)
        "已转发",  # Forwarded (Mail state)
        "已回覆",
        "已轉寄",
        "發佈日期",  # Published date (a sort header)
        "預先發佈",  # Prerelease
    ],
)
def test_state_and_date_labels_with_those_words_ask(name):
    assert risky(name) and asks(name), name
