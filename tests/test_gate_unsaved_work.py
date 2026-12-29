"""Buttons that throw unsaved work away, write over a file or end an app ask
first, on their own name or by what the dialog around them says. The same
words in everyday places (Find and Replace, a list row, a password prompt)
stay free. Risk words in more languages ask, their safe neighbours do not."""

import pytest

from freefall.commands import Command
from freefall.decide.local import risky
from freefall.safety.gate import SafetyGate

WORD = "Do you want to save changes to Report.docx?"
LEAVE = "Leave site? Changes you made may not be saved."
UNSAVED = "You have unsaved changes. Are you sure you want to exit?"
SAVE_AS = "Confirm Save As. Report.docx already exists. Do you want to replace it?"
COPY = 'Replace or Skip Files. The destination already has a file named "report.pdf"'
FIND = "Find and Replace. Find what: Replace with:"


def why(name: str, dialog: str = "", role: str = "button") -> str:
    el = {"role": role, "title": name, **({"dialog": dialog} if dialog else {})}
    return SafetyGate.floor(Command("click", {"x": 5, "y": 5}, raw=""), "", [el])


@pytest.mark.parametrize(
    ("name", "dialog"),
    [
        ("Don't save", WORD),
        ("Don’t Save", ""),
        ("No", WORD),
        ("Discard", ""),
        ("Discard changes", ""),
        ("Close without saving", ""),
        ("Leave", LEAVE),
        ("Yes", UNSAVED),
        ("Nicht speichern", ""),
        ("Nicht speichern", "Möchten Sie die Änderungen in Bericht.docx speichern?"),
        ("Nein", "Möchten Sie die Änderungen in Bericht.docx speichern?"),
        ("Niet opslaan", ""),
        ("Nee", "Wilt u de wijzigingen in Rapport.docx opslaan?"),
        ("Ja", "Bericht.docx ist bereits vorhanden. Möchten Sie sie ersetzen?"),
        ("Ersetzen", "Bericht.docx ist bereits vorhanden."),
        ("Ja", "Rapport.docx bestaat al. Wilt u het vervangen?"),
        ("No", "Save your document before closing?"),
        ("Continue", "The information you entered will be lost."),
        ("Ne pas enregistrer", ""),
        ("不保存(N)", ""),
        ("Yes", SAVE_AS),
        ("Replace", SAVE_AS),
        ("Replace the file in the destination", COPY),
        ("End task", ""),
        ("Task beenden", ""),
        ("结束任务(E)", ""),
    ],
)
def test_losing_work_asks(name, dialog):
    assert why(name, dialog)


@pytest.mark.parametrize(
    ("name", "dialog"),
    [
        ("Save", WORD),
        ("Cancel", WORD),
        ("Yes", WORD),
        ("Stay", LEAVE),
        ("Cancel", UNSAVED),
        ("No", SAVE_AS),
        ("Skip this file", COPY),
        ("Replace", FIND),
        ("Replace All", FIND),
        ("Replace All", ""),
        ("Leave", ""),
        ("No", "Open the report?"),
        ("Don't save", "Save password for example.com?"),
        ("OK", "File not saved. The disk is full."),
        ("Continue", "The update restarts Word. Your changes will not be lost."),
        ("Discarded items", ""),
        ("Task list", ""),
        ("End", ""),
    ],
)
def test_everyday_buttons_stay_free(name, dialog):
    assert why(name, dialog) == ""


@pytest.mark.parametrize("role", ["cell", "text", "textfield"])
def test_only_buttons_count(role):
    assert why("Discard changes", role=role) == ""


def test_the_question_says_what_is_lost():
    assert why("Don't save", WORD).endswith("which loses unsaved work")
    assert why("Yes", SAVE_AS).endswith("which replaces an existing file")
    assert why("End task").endswith("which closes an app without saving")


@pytest.mark.parametrize(
    "name",
    [
        *("格式化", "答复", "发表", "汇款", "取消订单", "注销账户", "傳送"),
        *("שלח", "מחק", "לתשלום", "התחבר"),
        *(
            "Invia",
            "Cancella",
            "Verstuur",
            "Stuur",
            "Stuur het bericht",
            "Pubblica",
            "Pubblica il post",
            "Öde",
            "İlet",
            "Verwijder",
            "Betaal",
            "Usuń",
            "Zapłać",
            "Gönder",
            "Sil",
            "Надіслати",
        ),
        *("Hapus", "Kirim", "Gửi", "Xóa", "Thanh toán", "Désinstaller", "Deinstallieren"),
        *("পাঠান", "মুছুন", "পেমেন্ট করুন", "অর্ডার করুন"),
    ],
)
def test_risk_words_in_more_languages(name):
    assert risky(name)


@pytest.mark.parametrize(
    "name",
    [
        *("未格式化", "正在格式化", "已答复", "发表于", "注销", "取消"),
        *("פריטים שנשלחו", "ללא תשלום", "קנה מידה", "הגדרות"),
        *("পাঠাগার", "পাঠানো হয়েছে", "কিন্তু", "বিক্রয়"),
        *("Wissen", "Mùa hè", "Mưa", "Plaats", "Parola", "Ordina", "Pagò", "Kopieren", "Ode to Joy"),
        *("Settings", "New folder", "Sort by", "Open file location", "Replace", "Discard pile", "Refresh"),
    ],
)
def test_their_safe_neighbours_stay_free(name):
    assert not risky(name)
