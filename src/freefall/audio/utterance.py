"""What a push-to-talk recording asks for, before anything is planned.

  heard_speech(pcm, rate)   False for silence: nothing is transcribed (or sent
                            to a cloud speech service) for a recording without
                            a single loud enough moment
  clean_transcript(text)    drops the non-speech tags speech-to-text writes for
                            noise ("[BLANK_AUDIO]", "(coughing)", "[gunshot]", "♪")
  is_stop(text)             True when the whole utterance is a stop word
                            ("stop", "arrête", "توقف" ...): the session stops
                            the running task instead of starting a new one

  is_wait(text)             "wait", "hold on", "that's enough": a stop only
                            while a task runs (server/session.py), since
                            nothing else is waiting for them

Stop words are whole utterances only, so "stop the timer" stays a task. Only
"no", "wait" and polite words may come before one ("no, stop!").
"""

from __future__ import annotations

import re
import unicodedata

from .vad import rms_dbfs

# Quieter than this in every 30 ms window: digital or near silence. Far below
# speech from any microphone (about -40 to -15 dBFS), so a quiet speaker
# still gets through; a noisy room does too and is left to the transcript check.
SILENCE_DBFS = -55.0
_WINDOW_S = 0.03


def heard_speech(pcm: bytes, rate: int) -> bool:
    step = max(2, int(rate * _WINDOW_S) * 2)
    return any(rms_dbfs(pcm[i : i + step]) > SILENCE_DBFS for i in range(0, len(pcm), step))


# A recognizer writes what it did not hear as words in brackets: [BLANK_AUDIO],
# [ Silence ], (coughs), (upbeat music), *laughs*, ♪ ... ♪, and the fullwidth
# brackets Japanese and Chinese engines use.
_TAGS = re.compile(r"\[[^\]]*\]|\([^)]*\)|（[^）]*）|［[^］]*］|【[^】]*】|\*[^*]*\*|[♪♫]+")

# The words those annotations are made of. Everything else in brackets is
# something the user said: "search for (2024) revenue" and "translate (hello)"
# used to lose the bracketed part, which changes the request the planner gets.
# A group is dropped only when it names non-speech, and a group with a digit
# ("(2)", "(2024)") is kept whatever else it says. Anything this list does not
# know is kept: an annotation the planner reads is noise it can ignore, a word
# dropped here is a word the user said.
_TAG_WORDS = frozenset(
    {
        "blank",
        "audio",
        "silence",
        "silent",
        "pause",
        "noise",
        "noises",
        "music",
        "laughs",
        "laughing",
        "laughter",
        "cough",
        "coughs",
        "coughing",
        "sigh",
        "sighs",
        "sighing",
        "applause",
        "clapping",
        "claps",
        "beep",
        "beeps",
        "static",
        "gunshot",
        "gunshots",
        "rustling",
        "shuffling",
        "unintelligible",
        "inaudible",
        "indistinct",
        "mumbling",
        "humming",
        "singing",
        "breathing",
        "typing",
        "ringing",
        "barking",
        # the fullwidth forms (the same tags in Japanese and Chinese engines)
        "音楽",
        "雑音",
        "拍手",
        "無音",
        "咳",
        "笑い",
    }
)
_WORD = re.compile(r"[^\W_]+")  # a word, and BLANK_AUDIO as two


def _drop_tag(m: re.Match) -> str:
    """What a bracketed group becomes: " " when it is an annotation, else itself."""
    text = m.group(0)
    words = _WORD.findall(text)
    if not words or any(ch.isdigit() for ch in text):
        return " " if not words else text
    return " " if any(w.lower() in _TAG_WORDS for w in words) else text


def clean_transcript(text: str) -> str:
    """The spoken words only; "" when the transcript holds nothing but noise tags.

    Whether there is speech at all is decided with every bracketed group
    removed, as before: "(chuckles)", "[SOUND]" or "(2)" alone is not a
    request, whatever the group says. Only when there are spoken words outside
    the groups are the dictated groups kept beside them ("translate (hello)").
    """
    text = text or ""
    if not any(unicodedata.category(ch)[0] in "LN" for ch in _TAGS.sub(" ", text)):
        return ""
    return " ".join(_TAGS.sub(_drop_tag, text).split())


def _norm(text: str) -> str:
    """Lower case, no punctuation except ' and -, no combining marks (Arabic
    short vowels, decomposed accents), single spaces."""
    s = unicodedata.normalize("NFD", text.replace("’", "'").lower())
    s = "".join(
        " " if unicodedata.category(ch)[0] == "P" and ch not in "'-" else ch
        for ch in s
        if unicodedata.category(ch) != "Mn"
    )
    return " ".join(s.split()).strip(" '-")


_STOP_WORDS = {
    # English
    "stop",
    "stop it",
    "stop now",
    "stop right now",
    "stop that",
    "stop stop",
    "cancel",
    "cancel that",
    "cancel it",
    "abort",
    "halt",
    "never mind",
    "nevermind",
    "freeze",
    # French
    "arrêter",
    "arrête maintenant",
    "ça suffit",
    "arrête",
    "arrete",
    "arrêtez",
    "arretez",
    "arrête-toi",
    "arrête toi",
    "arrête ça",
    "stoppe",
    "annule",
    "annuler",
    # Spanish, Portuguese
    "para",
    "pare",
    "detente",
    "alto",
    "cancela",
    "basta",
    "parar",
    "para ya",
    "detener",
    "cancelar",
    "ya basta",
    "pare agora",
    "chega",
    # German
    "stoppen",
    "anhalten",
    "es reicht",
    "stopp",
    "abbrechen",
    "aufhören",
    "hör auf",
    # Italian, Polish
    "ferma",
    "fermati",
    "annulla",
    "zatrzymaj",
    "przestań",
    "anuluj",
    # Hebrew
    "עצור",
    "עצרי",
    "תעצור",
    "תעצרי",
    "עצור עכשיו",
    "הפסק",
    "הפסיקי",
    "תפסיק",
    "תפסיקי",
    "מספיק",
    "ביטול",
    "בטל",
    "תבטל",
    "סטופ",
    # Arabic (with and without the article and hamza forms)
    "توقف",
    "وقف",
    "قف",
    "أوقف",
    "اوقف",
    "كفى",
    "إلغاء",
    "الغاء",
    "ألغ",
    "الغ",
    # Hindi, Chinese, Japanese, Korean
    "रुको",
    "बंद करो",
    "रुक जाओ",
    "रुकिए",
    "रोको",
    "बस करो",
    "रद्द करो",
    "停",
    "停止",
    "停下",
    "别动",
    "取消",
    "止めて",
    "やめて",
    "ストップ",
    "止まれ",
    "止まって",
    "やめてください",
    "止めてください",
    "停止してください",
    "キャンセル",
    "中止",
    "멈춰",
    "그만",
    "정지",
    "그만해",
    "그만하세요",
    "멈춰줘",
    "멈추세요",
    "취소",
    "중지",
    # Czech ("Prestan" without the accents matches too: _norm drops them)
    "zastav",
    "zastav se",
    "přestaň",
    # Russian
    "стоп",
    "остановись",
    "хватит",
    "отмена",
    "остановитесь",
    "стой",
    "прекрати",
    "перестань",
    "отмени",
}
_STOP_WORDS = {_norm(w) for w in _STOP_WORDS}
_POLITE = r"hey|ok|okay|please|freefall|s'il te plait|por favor|bitte|من فضلك"
# "No, stop!", "wait, stop": what people say first when it does the wrong thing.
# No Arabic word: there it means do not stop.
_BEFORE = r"no|nope|wait|hold on|oh|just|non|attends|attendez|nein|warte|espera|нет|подожди"
_LEAD = re.compile(rf"^(?:(?:{_POLITE}|{_BEFORE})\s+)+")
# Without a comma, Spanish and Italian "no para", "non fermarti" and "espera
# para" say not to stop, or to wait before something: only words that are a
# stop after "no" in English, German and French count there.
_NEGATES = re.compile(
    r"\b(?:non?\s+(?!(?:non?|nope|stopp?|cancel|abort|arrêtez?|arretez?|please|wait|oh|just|hold on|freefall)\b)|espera\s+)\w",
    re.I,
)
_TRAIL = re.compile(rf"(?:\s+(?:{_POLITE}))+$")

# The ASCII-only brackets the stop check removed before the fullwidth ones were
# added to _TAGS. A fullwidth group such as "（停止）" or "【停止】" is a stop under
# this clean, and a stop must never be lost by a wider tag list.
_ASCII_TAGS = re.compile(r"\[[^\]]*\]|\([^)]*\)|\*[^*]*\*|[♪♫]+")


def _ascii_clean(text: str) -> str:
    words = _ASCII_TAGS.sub(" ", text or "")
    if not any(unicodedata.category(ch)[0] in "LN" for ch in words):
        return ""
    return " ".join(words.split())


def _is_stop_words(cleaned: str) -> bool:
    s = _norm(cleaned)
    if s not in _STOP_WORDS and _NEGATES.search(unicodedata.normalize("NFC", cleaned)):
        return False
    s = _TRAIL.sub("", _LEAD.sub("", s)).strip()
    if s in _STOP_WORDS:
        return True
    # "stop, stop" / "arrête arrête"
    parts = s.split()
    return len(parts) in (2, 3) and len(set(parts)) == 1 and parts[0] in _STOP_WORDS


_A_MOMENT = r"(?: (?:a|one) (?:second|sec|moment|minute))?"
_WAIT = (
    rf"(?:wait|hold on|hang on){_A_MOMENT}|pause|(?:that's |that is )?enough"
    r"|stop (?:it|that|this|everything|the task|what(?:ever)? (?:you're|you are) doing|doing (?:that|this|it)"
    r"|typing|clicking|scrolling|writing|moving|there|right there|immediately)"
)
_WAITS = re.compile(rf"\b(?:{_WAIT}|no no)\b")
_ONLY_WAITS = re.compile(rf"(?:(?:{_WAIT}|no|oh|ok|okay|hey|please|just|now|freefall)(?: |$))+")


def is_wait(text: str) -> bool:
    """ "Wait", "hold on", "that's enough", "stop typing", as the whole
    utterance: a stop when a task is running. Not a stop word of its own,
    since with no task running it asks for nothing."""
    s = _norm(clean_transcript(text))
    return bool(_WAITS.search(s) and _ONLY_WAITS.fullmatch(s))


def is_stop(text: str) -> bool:
    # Every bracketed group is removed before matching, dictated or not:
    # "(clears throat) Stop." and "stop (2)" are a stop, and a running task
    # must not go on acting after the person said it. The text is also checked
    # with only ASCII brackets removed, so a fullwidth "（停止）" still stops.
    return _is_stop_words(_TAGS.sub(" ", clean_transcript(text))) or _is_stop_words(_ascii_clean(text))
