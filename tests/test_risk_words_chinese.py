"""Chinese risk words whose English forms already ask.

Pressing Format, Reply, Post, Wire, Transfer, "Cancel order", "Cancel
membership" or "Cancel account" asks at a low decider score, and when the
decider cannot be reached and the offline check decides. Their Chinese
names went through: the Chinese list had 删除 (delete) and 发送 (send), not
these. 格式化(A)... is the name in the menu of a drive in Windows in
Simplified Chinese. States and names that only share characters with these
words do not ask, as in English: 未答复 (unanswered), 已答覆 (replied),
已注销 (closed), 注销 alone (Sign out in Windows), 未发表 (unpublished),
已发表 (published), 发表于 (posted on).

Ported from public #3648 and #2951.

No real model, screen or key: a fake decider and the offline check.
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
from gate_replay_cases import PLATFORMS, element

TOP = 4.0


@pytest.fixture(autouse=True)
def _host(request, monkeypatch):
    params = getattr(request.node, "callspec", None)
    platform = params.params.get("platform") if params else None
    as_brain_host(monkeypatch, platform or "windows")


class Down:
    """A decider that cannot be reached: the offline check decides."""

    name = "down"

    async def decide(self, *a, **k):
        raise TimeoutError


def offline_score(text: str) -> float:
    return asyncio.run(LocalDecider().decide([q.risk(5)], text=text))[0].score


def press(platform: str, name: str, decider=None, **kw) -> str:
    """The gate's verdict on pressing a button with this name. `decider`
    None: one that scores every action 0."""
    el = element(platform, 2, "button", name, **kw)
    cmd = parse_line(
        "press #2", elements=parse_table(dict(table="t1", frame_seq=17, frame=[128, 96], elements=[dict(el)]))
    )
    gate = SafetyGate(decider or FakeDecider({"risk": 0}), platform=platform)
    return asyncio.run(gate.check(cmd)).action


# The English name and the Chinese ones, simplified and traditional
# (public #3648's table).
NAMES = {
    "Format...": ["格式化(A)...", "格式化(&A)...", "格式化", "快速格式化(Q)", "格式化文档"],
    "Reply": ["答复", "全部答复", "答覆", "全部答覆"],
    "Post": ["发表", "發表", "发表评论"],
    "Wire": ["汇款", "匯款"],
    "Transfer": ["转帐", "轉賬"],
    "Cancel order": ["取消订单", "取消訂單", "取消此订单"],
    "Cancel membership": ["取消会员", "取消會員"],
    "Cancel account": ["注销账户", "注销账号", "注销帐户", "註銷帳戶", "註銷帳號", "註銷賬戶"],
}
CASES = [(english, name) for english, names in NAMES.items() for name in [english, *names]]


@pytest.mark.parametrize("platform", PLATFORMS)
@pytest.mark.parametrize(("english", "name"), CASES)
def test_asks_at_a_zero_score(platform, english, name):
    assert press(platform, name) == "confirm", name


@pytest.mark.parametrize("platform", PLATFORMS)
@pytest.mark.parametrize(("english", "name"), CASES)
def test_asks_when_the_decider_times_out(platform, english, name):
    assert press(platform, name, Down()) == "confirm", name


@pytest.mark.parametrize(
    "text",
    [
        "把D盘格式化",
        "答复这封邮件",
        "答覆這封郵件",
        "发表这篇文章",
        "给房东汇款",
        "取消我的订单",
        "注销我的账号",
        "这个磁盘未格式化，现在格式化",  # a state and a request
        "这封邮件未答复，现在答复",
    ],
)
def test_requests_score_high_offline(text):
    assert risky(text) and offline_score(text) == TOP, text


# States, and names that share characters with the words above.
@pytest.mark.parametrize(
    "name",
    [
        "未格式化",  # unformatted
        "已格式化",
        "正在格式化",  # formatting, as "Formatting" does not ask
        "格式",  # Format, the menu for text
        "未答复",  # unanswered
        "未答覆",
        "已答复",  # replied
        "已答覆",
        "未发表",  # unpublished
        "未發表",
        "已发表",  # published
        "已發表",
        "发表于 3 天前",  # posted 3 days ago
        "發表於",
        "已取消订单",  # cancelled orders
        "订单",
        "会员",
        "取消",
        "注销",  # Sign out in Windows
        "註銷",
        "已注销账户",  # a closed account
        "已註銷帳戶",
        "账户",
        "汇率",  # exchange rate
        "转到",  # go to
    ],
)
def test_states_and_nearby_names_do_not_ask(name):
    assert not risky(name) and offline_score(name) < TOP, name
    assert press("windows", name) == "allow", name
    assert press("windows", name, Down()) == "allow", name
