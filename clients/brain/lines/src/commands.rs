//! The line grammar: one command per line, parsed as soon as its newline
//! arrives. Port of `freefall/commands.py` (parse_line, LineParser, the
//! 0-1000 grid), output for output: the same Command or Rejected, the same
//! canonical line, the same reason text (`tests/parity.rs`).
//!
//! Args stay a JSON map, as in Python's `Command.args`, so the brain's later
//! phases and the parity fixture read them the same way.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use freefall_pycompat::pattern::Flags;
use freefall_pycompat::re::{PyRe, group};
use freefall_pycompat::text::{self, is_printable, len, lower, lstrip, prefix, repr, round, strip, suffix};
use serde_json::{Map, Value, json};

use crate::draw;
use crate::elements::element_role;
use crate::keys::{is_modifier, normalize_key, parse_combo};
use crate::links::link_error;

pub const VERBS: &[&str] = &[
    "move",
    "click",
    "double",
    "drag",
    "scroll",
    "type",
    "press",
    "hold",
    "release",
    "wait",
    "wait_for",
    "wait_gone",
    "inspect",
    "say",
    "done",
    "task",
    "note",
    "point",
    "focus",
    "open",
    "menu",
    "ink",
    "copy",
];
pub const VERB_ALIASES: &[(&str, &str)] = &[
    ("doubleclick", "double"),
    ("double_click", "double"),
    ("dblclick", "double"),
    ("rightclick", "click"),
    ("right_click", "click"),
    ("mouse_move", "move"),
    ("hover", "move"),
    ("key", "press"),
    ("hotkey", "press"),
    ("keypress", "press"),
    ("sleep", "wait"),
    ("finish", "done"),
    ("write", "type"),
];
pub const ELEMENT_VERBS: &[&str] = &["el_press", "el_type", "el_focus"];
pub const POINTER: &[&str] = &["move", "click", "double", "drag", "scroll", "inspect"];
pub const RECT_VERBS: &[&str] = &["inspect", "highlight", "copy"];
pub const STRING_VERBS: &[&str] = &["type", "say", "done", "note", "point", "open", "menu"];
pub const MAX_WAIT_MS: i64 = 10_000;
pub const MAX_SEMANTIC_WAIT_MS: i64 = 5_000;
pub const MAX_WAIT_TEXT_CHARS: usize = 120;
pub const MIN_COPY_PX: i64 = 8;
pub const MAX_TYPE_CHARS: usize = 2_000;
pub const MAX_POINT_CHARS: usize = 200;
pub const MAX_OPEN_CHARS: usize = 200;
pub const MAX_LABEL_CHARS: usize = 120;
pub const MAX_ELEMENT_ID: i64 = 100_000;
pub const GRID: i64 = 1000;
pub const NAME_KEYS: &[&str] = &["title", "label", "placeholder", "help", "id"];

/// Every verb the parser knows, drawing verbs included.
pub fn is_verb(v: &str) -> bool {
    VERBS.contains(&v) || draw::is_draw_verb(v)
}

/// `VERB_ALIASES`: the command aliases, then the drawing aliases (`rect` ...).
fn alias(v: &str) -> String {
    VERB_ALIASES
        .iter()
        .find(|(a, _)| *a == v)
        .map_or_else(|| draw::alias(v), |(_, b)| b.to_string())
}

pub fn is_coord_verb(v: &str) -> bool {
    POINTER.contains(&v) || ["point_at", "circle", "arrow", "highlight", "copy"].contains(&v)
}

/// The element table the model was shown this turn: `table` is its id
/// (null for a plain map), `items` the elements by number.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Elements {
    pub table: Value,
    pub items: BTreeMap<i64, Value>,
}

impl Elements {
    pub fn get(&self, n: i64) -> Option<&Value> {
        self.items.get(&n)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    pub verb: String,
    pub args: Map<String, Value>,
    pub raw: String,
    pub index: i64,
    /// The line as the model wrote it, when `raw` was rewritten.
    pub source: Option<String>,
}

impl Command {
    pub fn new(verb: &str, args: Map<String, Value>, raw: &str, index: i64) -> Command {
        Command {
            verb: verb.into(),
            args,
            raw: raw.into(),
            index,
            source: None,
        }
    }

    pub fn as_written(&self) -> &str {
        self.source.as_deref().unwrap_or(&self.raw)
    }

    pub fn int(&self, k: &str) -> i64 {
        self.args.get(k).and_then(Value::as_i64).unwrap_or(0)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rejected {
    pub raw: String,
    pub reason: String,
    pub index: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Parsed {
    Command(Command),
    Rejected(Rejected),
}

impl Parsed {
    /// The shape the parity fixture uses for Python's result.
    pub fn to_json(&self) -> Value {
        match self {
            Parsed::Command(c) => json!({
                "verb": c.verb, "args": Value::Object(c.args.clone()), "raw": c.raw,
                "index": c.index, "source": c.source,
            }),
            Parsed::Rejected(r) => json!({"rejected": true, "raw": r.raw, "reason": r.reason, "index": r.index}),
        }
    }
}

pub(crate) fn rejected(raw: &str, reason: impl Into<String>, index: i64) -> Option<Parsed> {
    Some(Parsed::Rejected(Rejected {
        raw: raw.into(),
        reason: reason.into(),
        index,
    }))
}

macro_rules! args {
    ($($k:expr => $v:expr),* $(,)?) => {{
        #[allow(unused_mut)]
        let mut m = Map::new();
        $(m.insert($k.to_string(), json!($v));)*
        m
    }};
}
pub(crate) use args;

pub(crate) struct Res {
    pub prefix: PyRe,
    pub call: PyRe,
    pub key_missing: PyRe,
    pub verb: PyRe,
    pub num: PyRe,
    pub element: PyRe,
    pub point: PyRe,
    pub sep: PyRe,
    pub click_count: PyRe,
    pub task_id: PyRe,
    pub fence_tag: PyRe,
    pub two_word_click: PyRe,
    pub echo_status: PyRe,
    pub echo: PyRe,
    pub quoted: PyRe,
    pub type_echo: PyRe,
    pub option_head: PyRe,
    pub bracketed_option: PyRe,
}

const NUM: &str = r"-?\d+(?:\.\d+)?";

pub(crate) fn res() -> &'static Res {
    static R: OnceLock<Res> = OnceLock::new();
    R.get_or_init(|| {
        let dotall = Flags {
            dotall: true,
            ..Flags::default()
        };
        let ignorecase = Flags {
            ignore_case: true,
            ..Flags::default()
        };
        Res {
            prefix: PyRe::plain(r"^\s*(?:[-*•>]+\s*|\d+[.)]\s+|`+)?"),
            call: PyRe::plain(r"^([A-Za-z_]+)\((.*)\)\s*;?$"),
            // A key line whose key is still missing: `press`, `press cmd+`.
            key_missing: PyRe::new(
                r"(?:press|key|hotkey|keypress|hold|release)(?:\s(?:[^+]+\+)+)?",
                Flags {
                    ignore_case: true,
                    ..Flags::default()
                },
            ),
            verb: PyRe::plain(r"([A-Za-z_]+)\b(.*)$"),
            num: PyRe::plain(NUM),
            element: PyRe::new(r"#(\d{1,6})\b(.*)$", dotall),
            point: PyRe::new(&format!(r"({NUM})[\s,]+({NUM})(.*)$"), dotall),
            sep: PyRe::plain(r"[\s,]+"),
            click_count: PyRe::plain(r"x[1-3]"),
            task_id: PyRe::plain(r"[0-9]{1,18}"),
            fence_tag: PyRe::plain(r"[A-Za-z0-9_-]+"),
            two_word_click: PyRe::new(
                r"^[\s-]*click\b(.*)$",
                Flags {
                    ignore_case: true,
                    dotall: true,
                    ..Flags::default()
                },
            ),
            echo_status: PyRe::plain(r"\s*\([^()\r\n]{1,300}\)$"),
            echo: PyRe::plain(r#"on [a-z][a-z ]{0,40}?(?: (?:in )?"(?:[^"\\]|\\.)*")?"#),
            quoted: PyRe::new(r#"(?:"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*')"#, dotall),
            type_echo: PyRe::new(r#"("(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*')\s+(on .*)"#, dotall),
            option_head: PyRe::new(
                &format!(r"(?:((?:right_?)?click)\s+(?:{NUM}[\s,]+{NUM}|#\d+)|(?:hold|release)\s+mouse)(?![\w.])"),
                ignorecase,
            ),
            bracketed_option: PyRe::new(r"\[\s*(left|right|middle|x[1-3])\s*\]", ignorecase),
        }
    })
}

/// Double-quoted, with the escapes `unquote` (and the Swift parser) read.
pub fn quote(text: &str) -> String {
    let s = text
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\t', "\\t");
    format!("\"{s}\"")
}

fn quoted(s: &str) -> bool {
    let c: Vec<char> = s.chars().collect();
    c.len() >= 2 && (c[0] == '"' || c[0] == '\'') && c[c.len() - 1] == c[0]
}

/// `_unquote`: strip, then drop matching quotes and read the escapes.
pub fn unquote(text: &str) -> String {
    let s = strip(text);
    if !quoted(s) {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let inner = &chars[1..chars.len() - 1];
    let mut out = String::new();
    let mut i = 0;
    while i < inner.len() {
        let ch = inner[i];
        if ch == '\\' && i + 1 < inner.len() {
            match inner[i + 1] {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                '"' => out.push('"'),
                '\'' => out.push('\''),
                '\\' => out.push('\\'),
                other => {
                    out.push('\\');
                    out.push(other);
                }
            }
            i += 2;
            continue;
        }
        out.push(ch);
        i += 1;
    }
    out
}

/// `_quoted_then_prose`: the quoted part of `text` when a closed quote is followed
/// by more words and the text does not end with that quote (the planner's own
/// reasoning after a say). None otherwise.
fn quoted_then_prose(text: &str) -> Option<String> {
    let s: Vec<char> = strip(text).chars().collect();
    if s.len() < 2 || !(s[0] == '"' || s[0] == '\'') || s[s.len() - 1] == s[0] {
        return None;
    }
    let mut i = 1;
    while i < s.len() {
        if s[i] == '\\' {
            i += 2;
            continue;
        }
        if s[i] == s[0] {
            let tail: String = s[i + 1..].iter().collect();
            return if strip(&tail).is_empty() {
                None
            } else {
                Some(s[..=i].iter().collect())
            };
        }
        i += 1;
    }
    None
}

/// True when `text` opens a quote that never closes (a cut-off line).
/// The line without a trailing `# comment` or `// comment` (mirror of Python
/// `_drop_comment`): cut before parsing, so the line the client is sent is
/// the line the gate judged. A comment is a word outside quotes, after the
/// verb and at least one word of its own, that starts with `//` or with `#`
/// and no digit. A string verb's text must be quoted, and a quote that never
/// closes leaves the line as it is.
fn drop_comment(s: &str) -> String {
    let Some(m) = res().verb.match_(s) else {
        return s.to_string();
    };
    let verb_word = group(&m, 1);
    if STRING_VERBS.contains(&alias(&verb_word.to_ascii_lowercase()).as_str()) {
        let mut t = strip(group(&m, 2));
        if let Some(after) = t.strip_prefix(':') {
            t = strip(after);
        }
        if !(t.starts_with('"') || t.starts_with('\'')) {
            return s.to_string();
        }
    }
    let chars: Vec<char> = s.chars().collect();
    let mut words = 0;
    let mut i = verb_word.chars().count();
    let mut gap = true; // the first word may touch the verb: type"hello"
    while i < chars.len() {
        let ch = chars[i];
        if text::is_space(ch) {
            gap = true;
            i += 1;
            continue;
        }
        if gap {
            words += 1;
            gap = false;
            let digit = chars.get(i + 1).is_some_and(|c| c.is_ascii_digit());
            let slashes = ch == '/' && chars.get(i + 1) == Some(&'/');
            if words >= 2 && (slashes || (ch == '#' && !digit)) {
                return text::rstrip(&chars[..i].iter().collect::<String>()).to_string();
            }
        }
        if ch == '"' || ch == '\'' {
            match quote_end(&chars[i..]) {
                Some(end) => i += end + 1,
                None => return s.to_string(),
            }
            continue;
        }
        i += 1;
    }
    s.to_string()
}

/// Index (in chars) of the quote that closes the one `s` opens with, or None
/// (mirror of Python `_quote_end`).
fn quote_end(s: &[char]) -> Option<usize> {
    if s.is_empty() || !(s[0] == '"' || s[0] == '\'') {
        return None;
    }
    let mut i = 1;
    while i < s.len() {
        if s[i] == '\\' {
            i += 2;
            continue;
        }
        if s[i] == s[0] {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn unterminated_quote(text: &str) -> bool {
    let s: Vec<char> = strip(text).chars().collect();
    !s.is_empty() && (s[0] == '"' || s[0] == '\'') && quote_end(&s).is_none()
}

/// What follows the closing quote of a line's quoted text, stripped (mirror
/// of Python `_after_quote`).
fn after_quote(rest: &str) -> String {
    let s: Vec<char> = strip(rest).chars().collect();
    match quote_end(&s) {
        Some(end) if end > 0 => strip(&s[end + 1..].iter().collect::<String>()).to_string(),
        _ => String::new(),
    }
}

/// `_SMART`: curly quotes read as straight ones.
fn straight(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '“' | '”' | '„' => '"',
            '‘' | '’' => '\'',
            c => c,
        })
        .collect()
}

fn clean(line: &str) -> String {
    let s = straight(line);
    let r = res();
    let s = strip(&s).to_string();
    let bare = r.prefix.sub(&s, 1, |_| String::new());
    let opened = s[..s.len() - bare.len()].matches('`').count();
    let s = bare.trim_end_matches('`');
    let closed = bare.len() - s.len();
    let mut s = strip(s).to_string();
    if closed == opened + 1 && r.key_missing.is_full(&s) {
        // The backtick is the key (press cmd+`), not the end of inline code.
        s.push_str(if s.ends_with('+') { "`" } else { " `" });
    }
    // click(10, 20) / click 10,20 -> click 10 20
    r.call.sub(&s, 0, |c| format!("{} {}", group(c, 1), group(c, 2)))
}

/// `click 10 20 [left]` -> `click 10 20 left` (mirror of Python
/// `_unbracket_options`): options copied with the prompt's brackets, only on
/// a point, #N or mouse line, and only when every option is one button and
/// one count at most (one button for a mouse line, `right` for a right
/// click). Anything else is left as written, and refused as before.
fn unbracket_options(s: &str) -> String {
    let r = res();
    let Some(m) = r.option_head.match_(s) else {
        return s.to_string();
    };
    let end = m.get(0).unwrap().end();
    let tail = &s[end..];
    if !(tail.contains('[') || tail.contains(']')) || tail.contains('"') || tail.contains('\'') {
        return s.to_string();
    }
    let tail = r.bracketed_option.sub(tail, 0, |c| format!(" {} ", group(c, 1)));
    if tail.contains('[') || tail.contains(']') {
        return s.to_string();
    }
    let options: Vec<String> = r
        .sep
        .split(&tail)
        .into_iter()
        .filter(|t| !t.is_empty())
        .map(lower)
        .collect();
    let buttons: Vec<&str> = options
        .iter()
        .map(String::as_str)
        .filter(|t| ["left", "right", "middle"].contains(t))
        .collect();
    let counts = options.iter().filter(|t| r.click_count.is_full(t)).count();
    let click = m.get(1).map(|c| c.as_str());
    let ok = buttons.len() <= 1
        && counts <= usize::from(click.is_some())
        && buttons.len() + counts == options.len()
        && match click {
            Some(c) if lower(c) != "click" => buttons.is_empty() || buttons == ["right"],
            _ => true,
        };
    if ok {
        text::squash(&format!("{}{tail}", &s[..end]))
    } else {
        s.to_string()
    }
}

/// A number token: `float()` then `round()`, within a 32-bit int, or None.
pub(crate) fn number(t: &str) -> Option<i64> {
    if !res().num.is_full(t) {
        return None;
    }
    let v = text::float(t)?;
    if !(-(2f64.powi(31))..=2f64.powi(31) - 1.0).contains(&v) {
        return None;
    }
    Some(round(v))
}

fn nums(tokens: &[&str], n: usize) -> Option<Vec<i64>> {
    if tokens.len() < n {
        return None;
    }
    tokens[..n].iter().map(|t| number(t)).collect()
}

fn starts_with_num(s: &str) -> bool {
    res().num.match_(s).is_some()
}

/// Remove balanced `[bracket]` and `(parenthesis)` notes, respecting nested
/// notes and quotes (mirror of Python `_strip_notes`).
fn strip_notes(text: &str) -> String {
    let mut out = String::new();
    let mut stack: Vec<char> = Vec::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in text.chars() {
        if let Some(q) = quote {
            if stack.is_empty() {
                out.push(ch);
            }
            if q == '"' && escaped {
                escaped = false;
            } else if q == '"' && ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        if !stack.is_empty() {
            if ch == '"' || ch == '\'' {
                quote = Some(ch);
            } else if ch == '(' || ch == '[' {
                stack.push(ch);
            } else if (ch == ')' && stack.last() == Some(&'(')) || (ch == ']' && stack.last() == Some(&'[')) {
                stack.pop();
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            out.push(ch);
        } else if ch == '(' || ch == '[' {
            stack.push(ch);
        } else {
            out.push(ch);
        }
    }
    out
}

/// True when tokens after a verb's own arguments include another command word
/// (mirror of Python `_trailing_command`).
fn trailing_command(tokens: &[&str]) -> bool {
    if tokens.is_empty() {
        return false;
    }
    let text = strip_notes(&tokens.join(" "));
    for word in text::split(&text) {
        let Some(m) = res().verb.match_(word) else {
            continue;
        };
        let leading = lower(group(&m, 1));
        if is_verb(&alias(&leading)) {
            return true;
        }
    }
    false
}

/// An optional quoted label after a point: "" when absent, None when the
/// tail is not one short quoted string.
fn label(tail: &str) -> Option<String> {
    let mut tail = strip(tail);
    if let Some(t) = tail.strip_prefix(':') {
        tail = strip(t);
    }
    if tail.is_empty() {
        return Some(String::new());
    }
    if !quoted(tail) {
        return None;
    }
    let text = text::squash(&unquote(tail));
    if len(&text) > MAX_LABEL_CHARS || !is_printable(&text) {
        return None;
    }
    Some(text)
}

/// The element's visible name: title, label, placeholder, help, then id.
pub fn element_name(el: &Value) -> String {
    for k in NAME_KEYS {
        if let Some(Value::String(v)) = el.get(*k) {
            let v = strip(v);
            if !v.is_empty() {
                return v.to_string();
            }
        }
    }
    String::new()
}

/// `button "Send"`; an unnamed element by its nearest named ancestor
/// (`button in "Message actions"`). Untrusted app text, name capped at 80.
fn element_describe(el: &Value) -> String {
    let role = el.as_object().map(element_role).unwrap_or_default();
    let name = element_name(el);
    if !name.is_empty() {
        return format!("{role} {}", quote(prefix(&name, 80)));
    }
    if let Some(Value::String(a)) = el.get("ancestor") {
        let a = strip(a);
        if !a.is_empty() {
            return format!("{role} in {}", quote(prefix(a, 80)));
        }
    }
    role
}

/// Whether what follows an element line is the history's words for that very
/// element: true (role and name are `el`'s), false (they name another one),
/// None (not the history's words at all). `named`: a quoted name alone
/// (`press #19 "Play"`) counts too, and must be the element's whole name (or
/// the 80 characters the history shows of it).
fn echoed_words(tail: &str, el: &Value, named: bool) -> Option<bool> {
    if named && res().quoted.is_full(tail) {
        let name = straight(&element_name(el));
        let said = unquote(tail);
        return Some(!name.is_empty() && (said == name || said == prefix(&name, 80)));
    }
    let mine = straight(&format!("on {}", element_describe(el)));
    let bare = res().echo_status.sub(tail, 0, |_| String::new());
    if tail == mine || bare == mine {
        return Some(true);
    }
    res().echo.is_full(&bare).then_some(false)
}

fn first_upper(word: &str) -> bool {
    word.chars().next().is_some_and(|c| c.is_ascii_uppercase())
}

#[allow(clippy::too_many_arguments)]
fn element_line(
    verb: &str,
    verb_raw: &str,
    verb_word: &str,
    rest: &str,
    raw: &str,
    index: i64,
    elements: Option<&Elements>,
) -> Option<Parsed> {
    let bad = |reason: String| rejected(raw, reason, index);
    let Some(m) = res().element.match_(rest) else {
        return if first_upper(verb_word) {
            None
        } else {
            bad(format!("{verb} needs #N (an element id from the table)"))
        };
    };
    let n = text::int(group(&m, 1))?;
    let mut tail = strip(group(&m, 2));
    if !(1..=MAX_ELEMENT_ID).contains(&n) {
        return bad(format!("no element #{n} in the table"));
    }
    let mut text_arg = None;
    let mut point_label = None;
    let mut echoed = false;
    let el = elements.and_then(|e| e.get(n)).filter(|el| el.is_object());
    if let Some(el) = el
        && verb != "point"
        && verb_raw != "rightclick"
        && verb_raw != "right_click"
    {
        // The history's own words after the line say nothing new when they
        // name #N, and are dropped. When they name another element, #N is not
        // the one meant: never pressed.
        let (kept, words) = if verb == "type" {
            match res().type_echo.fullmatch(tail) {
                Some(m) => (group(&m, 1), group(&m, 2)),
                None => ("", ""),
            }
        } else {
            ("", tail)
        };
        let same = if words.is_empty() {
            None
        } else {
            echoed_words(words, el, verb == "press" || verb == "click")
        };
        match same {
            Some(false) => {
                let said = res().echo_status.sub(words, 0, |_| String::new());
                let said = prefix(said.strip_prefix("on ").unwrap_or(&said), 100);
                return bad(format!(
                    "the line says #{n} is {said}, but #{n} is {} now; nothing was sent",
                    element_describe(el)
                ));
            }
            Some(true) => {
                echoed = true;
                tail = kept;
            }
            None => {}
        }
    }
    let kind;
    if verb == "point" {
        match label(tail) {
            Some(l) => point_label = Some(l),
            None => return bad("point #N takes an optional quoted label: point #N \"label\"".into()),
        }
        kind = "el_point";
    } else if verb == "press" || verb == "click" {
        if verb_raw == "rightclick" || verb_raw == "right_click" || !tail.is_empty() {
            return bad("press #N takes no options; use coordinates for right or multiple clicks".into());
        }
        kind = "el_press";
    } else if verb == "focus" {
        if !tail.is_empty() {
            return bad("focus #N takes no options".into());
        }
        kind = "el_focus";
    } else {
        let mut tail = tail;
        if let Some(t) = tail.strip_prefix(':') {
            tail = strip(t);
        }
        if !quoted(tail) {
            return bad("type #N needs quoted text: type #N \"text\"".into());
        }
        let t = unquote(tail);
        if t.is_empty() {
            return bad("type needs text".into());
        }
        if len(&t) > MAX_TYPE_CHARS {
            return bad(format!("type text longer than {MAX_TYPE_CHARS} chars"));
        }
        text_arg = Some(t);
        kind = "el_type";
    }
    let Some(elements) = elements else {
        return bad("no element table this turn; use coordinates".into());
    };
    let Some(el) = el.cloned() else {
        return bad(format!("no element #{n} in the table"));
    };
    if kind != "el_focus" && kind != "el_point" && el.get("enabled") == Some(&Value::Bool(false)) {
        return bad(format!("element #{n} is disabled"));
    }
    let mut a = args! {"el" => n, "element" => el.clone(), "table" => elements.table.clone()};
    let line = if kind == "el_point" {
        let l = point_label.unwrap_or_default();
        let shown = if l.is_empty() {
            prefix(&element_name(&el), MAX_LABEL_CHARS).to_string()
        } else {
            l.clone()
        };
        a.insert("label".into(), json!(shown));
        format!("point #{n}")
            + &if l.is_empty() {
                String::new()
            } else {
                format!(" {}", quote(&l))
            }
    } else if let Some(t) = text_arg {
        let line = format!("type #{n} {}", quote(&t));
        a.insert("text".into(), json!(t));
        line
    } else {
        format!("{} #{n}", if kind == "el_focus" { "focus" } else { "press" })
    };
    let mut cmd = Command::new(kind, a, &line, index);
    if raw != line && !echoed {
        cmd.source = Some(raw.into());
    }
    Some(Parsed::Command(cmd))
}

/// The screenshot bounds a point must fall in (None: any non-negative point).
#[derive(Debug, Clone, Copy)]
pub struct Bounds {
    pub width: Option<i64>,
    pub height: Option<i64>,
}

impl Bounds {
    pub fn contains(&self, x: i64, y: i64) -> bool {
        match (self.width, self.height) {
            (Some(w), Some(h)) => 0 <= x && x < w && 0 <= y && y < h,
            _ => x >= 0 && y >= 0,
        }
    }
}

/// Parse one line: None for blank lines and prose. `elements`: the table
/// the model was shown this turn; without it element lines are rejected.
/// `windows_keys`: the brain reads key names as on Windows.
pub fn parse_line(
    line: &str,
    width: Option<i64>,
    height: Option<i64>,
    index: i64,
    elements: Option<&Elements>,
    windows_keys: bool,
) -> Option<Parsed> {
    parse_line_in(line, width, height, index, elements, windows_keys, false)
}

/// parse_line; `grid`: the line is on the 0-1000 grid and goes through
/// grid_to_frame next, which checks pixel sizes (copy's minimum) once they
/// are pixels (Python parse_line's `grid`).
pub fn parse_line_in(
    line: &str,
    width: Option<i64>,
    height: Option<i64>,
    index: i64,
    elements: Option<&Elements>,
    windows_keys: bool,
    grid: bool,
) -> Option<Parsed> {
    let r = res();
    let s = clean(line);
    if s.is_empty() || s.starts_with('#') || s.starts_with("//") {
        return None;
    }
    let s = unbracket_options(&drop_comment(&s));
    let m = r.verb.match_(&s)?;
    let verb_word = group(&m, 1).to_string();
    let verb_raw = verb_word.to_ascii_lowercase();
    let mut verb = alias(&verb_raw);
    let mut rest = strip(group(&m, 2)).to_string();
    if verb == "double" || verb == "right" {
        // `double click X Y`, `double-click X Y`, `right click X Y` (mirror
        // of Python parse_line): run as `double X Y` / `click X Y right`.
        if let Some(two) = r.two_word_click.match_(&rest) {
            let tail = strip(group(&two, 1)).to_string();
            if tail.starts_with('#') {
                let form = if verb == "double" {
                    "double X Y"
                } else {
                    "click X Y right"
                };
                return rejected(
                    &s,
                    format!("{verb} click #N is not a command: write {form} with the element's @X,Y from the table"),
                    index,
                );
            }
            let head = if verb == "double" { "double" } else { "rightclick" };
            let out = parse_line_in(
                &format!("{head} {tail}"),
                width,
                height,
                index,
                elements,
                windows_keys,
                grid,
            );
            return match out {
                Some(Parsed::Command(c)) => {
                    let mut c2 = Command::new(&c.verb, c.args.clone(), "", index);
                    c2.raw = format_command(&c);
                    c2.source = Some(s.clone());
                    Some(Parsed::Command(c2))
                }
                Some(Parsed::Rejected(r)) => rejected(&s, r.reason, index),
                None => None,
            };
        }
    }
    if !VERBS.contains(&verb.as_str()) && !draw::is_draw_verb(&verb) {
        return None;
    }
    let raw = s.as_str();
    let bad = |reason: String| rejected(raw, reason, index);
    let bounds = Bounds { width, height };

    if verb == "ink" {
        let sub = r.verb.match_(&rest);
        let sub_verb = match &sub {
            Some(c) => draw::alias(&lower(group(c, 1))),
            None => String::new(),
        };
        if !draw::is_draw_verb(&sub_verb) {
            return if first_upper(&verb_word) {
                None
            } else {
                bad("ink needs a shape: box, circle, arrow, line, pen, clear...".into())
            };
        }
        let new_rest = strip(group(sub.as_ref().unwrap(), 2)).to_string();
        verb = sub_verb;
        rest = new_rest;
    }

    if verb == "double" && rest.starts_with('#') {
        return bad("double #N is not a command: write double X Y with the element's @X,Y from the table".into());
    }

    if verb == "focus" || (["press", "click", "type", "point"].contains(&verb.as_str()) && rest.starts_with('#')) {
        return element_line(&verb, &verb_raw, &verb_word, &rest, raw, index, elements);
    }

    if verb == "point" && starts_with_num(&rest) {
        let pm = r.point.match_(&rest);
        let xy = pm.as_ref().and_then(|c| nums(&[group(c, 1), group(c, 2)], 2));
        let Some(xy) = xy else {
            return bad("point needs X Y: point X Y \"label\"".into());
        };
        if !bounds.contains(xy[0], xy[1]) {
            return bad(format!("point {},{} outside screenshot", xy[0], xy[1]));
        }
        let Some(l) = label(group(pm.as_ref().unwrap(), 3)) else {
            return bad("point X Y takes an optional quoted label: point X Y \"label\"".into());
        };
        return Some(Parsed::Command(Command::new(
            "point_at",
            args! {"x" => xy[0], "y" => xy[1], "label" => l},
            raw,
            index,
        )));
    }

    if draw::is_draw_verb(&verb) {
        return draw::parse(&verb, &verb_word, &rest, raw, index, bounds, elements);
    }

    if STRING_VERBS.contains(&verb.as_str()) {
        let is_quoted = quoted(&rest);
        if !is_quoted && first_upper(&verb_word) {
            return None; // "Type the query into..." is prose, not a command
        }
        if let Some(t) = rest.strip_prefix(':') {
            rest = strip(t).to_string();
        }
        if verb == "say" {
            if let Some(q) = quoted_then_prose(&rest) {
                // Keep a second command for rejection, but trim a prose aside.
                let aside = strip(&rest[q.len()..]);
                if aside.starts_with("- ") || aside.starts_with("| ") || !trailing_command(&text::split(aside)) {
                    rest = q;
                }
            }
        }
        if unterminated_quote(&rest) {
            return bad("unterminated quoted string".into());
        }
        if !is_quoted {
            let tail = after_quote(&rest);
            if !tail.is_empty() {
                let words: Vec<&str> = text::split(&tail);
                if verb == "type" || verb == "open" || verb == "menu" || trailing_command(&words) {
                    return bad(format!(
                        "{verb} takes one quoted text and nothing after it: send one command per line"
                    ));
                }
            }
        }
        let t = unquote(&rest);
        if verb == "type" && t.is_empty() {
            return bad("type needs text".into());
        }
        if verb == "type" && len(&t) > MAX_TYPE_CHARS {
            return bad(format!("type text longer than {MAX_TYPE_CHARS} chars"));
        }
        if verb == "point" && !(!strip(&t).is_empty() && len(&t) <= MAX_POINT_CHARS && is_printable(&t)) {
            return bad(format!(
                "point needs one short instruction (1-{MAX_POINT_CHARS} printable chars)"
            ));
        }
        if verb == "menu" {
            let parts: Vec<_> = t.split('>').collect();
            if !is_quoted
                || !is_printable(&t)
                || len(&t) > 200
                || !(2..=3).contains(&parts.len())
                || parts.iter().any(|p| strip(p).is_empty())
            {
                return bad("menu needs a quoted path of 2 or 3 titles (up to 200 printable chars)".to_string());
            }
        }
        if verb == "open" {
            if !(!strip(&t).is_empty() && len(&t) <= MAX_OPEN_CHARS && is_printable(&t)) {
                return bad(format!(
                    "open needs an app, folder or link (1-{MAX_OPEN_CHARS} printable chars)"
                ));
            }
            if let Some(error) = link_error(&t) {
                return bad(error.to_string());
            }
        }
        return Some(Parsed::Command(Command::new(&verb, args! {"text" => t}, raw, index)));
    }

    let tokens: Vec<&str> = r.sep.split(&rest).into_iter().filter(|t| !t.is_empty()).collect();
    let first_is_num = tokens.first().is_some_and(|t| starts_with_num(t));
    let cmd = |verb: &str, a: Map<String, Value>| Some(Parsed::Command(Command::new(verb, a, raw, index)));

    match verb.as_str() {
        "move" | "double" => {
            let Some(xy) = nums(&tokens, 2) else {
                return if first_is_num {
                    bad(format!("{verb} needs X Y"))
                } else {
                    None
                };
            };
            if !bounds.contains(xy[0], xy[1]) {
                return bad(format!("point {},{} outside screenshot", xy[0], xy[1]));
            }
            if trailing_command(&tokens[2..]) {
                return bad(format!(
                    "{verb} takes X Y and nothing after it: send one command per line"
                ));
            }
            cmd(&verb, args! {"x" => xy[0], "y" => xy[1]})
        }
        "click" => {
            let Some(xy) = nums(&tokens, 2) else {
                return if first_is_num {
                    bad("click needs X Y".into())
                } else {
                    None
                };
            };
            if !bounds.contains(xy[0], xy[1]) {
                return bad(format!("point {},{} outside screenshot", xy[0], xy[1]));
            }
            let mut button = if verb_raw == "rightclick" || verb_raw == "right_click" {
                "right".to_string()
            } else {
                "left".to_string()
            };
            let mut count = 1;
            for t in &tokens[2..] {
                let tl = lower(t);
                if ["left", "right", "middle"].contains(&tl.as_str()) {
                    button = tl;
                } else if r.click_count.is_full(&tl) {
                    count = text::int(suffix(&tl, 1)).unwrap_or(0);
                } else {
                    return bad(format!("unknown click option {}", repr(t)));
                }
            }
            if !(1..=3).contains(&count) {
                return bad("click count must be 1-3".into());
            }
            cmd(
                "click",
                args! {"x" => xy[0], "y" => xy[1], "button" => button, "count" => count},
            )
        }
        "drag" => {
            let Some(v) = nums(&tokens, 4) else {
                return bad("drag needs X1 Y1 X2 Y2".into());
            };
            if !(bounds.contains(v[0], v[1]) && bounds.contains(v[2], v[3])) {
                return bad("drag point outside screenshot".into());
            }
            if trailing_command(&tokens[4..]) {
                return bad("drag takes X1 Y1 X2 Y2 and nothing after it: send one command per line".into());
            }
            cmd("drag", args! {"x1" => v[0], "y1" => v[1], "x2" => v[2], "y2" => v[3]})
        }
        "scroll" => {
            let Some(v) = nums(&tokens, 4) else {
                return bad("scroll needs X Y DX DY".into());
            };
            if !bounds.contains(v[0], v[1]) {
                return bad("scroll point outside screenshot".into());
            }
            if trailing_command(&tokens[4..]) {
                return bad("scroll takes X Y DX DY and nothing after it: send one command per line".into());
            }
            cmd("scroll", args! {"x" => v[0], "y" => v[1], "dx" => v[2], "dy" => v[3]})
        }
        "inspect" => {
            let Some(v) = nums(&tokens, 4) else {
                return bad("inspect needs X Y W H".into());
            };
            if v[2] <= 0 || v[3] <= 0 {
                return bad("inspect needs positive W H".into());
            }
            if trailing_command(&tokens[4..]) {
                return bad("inspect takes X Y W H and nothing after it: send one command per line".into());
            }
            cmd("inspect", args! {"x" => v[0], "y" => v[1], "w" => v[2], "h" => v[3]})
        }
        "copy" => {
            let Some(v) = nums(&tokens, 4) else {
                return bad("copy needs X Y W H".into());
            };
            // On the grid the minimum is in pixels: grid_to_frame checks it (public #3571).
            if !grid && copy_too_small(v[2], v[3]) {
                return bad(copy_too_small_reason());
            }
            if !bounds.contains(v[0], v[1]) {
                return bad("copy region starts outside screenshot".into());
            }
            if trailing_command(&tokens[4..]) {
                return bad("copy takes X Y W H and nothing after it: send one command per line".into());
            }
            cmd("copy", args! {"x" => v[0], "y" => v[1], "w" => v[2], "h" => v[3]})
        }
        "press" => {
            if tokens.is_empty() {
                return bad("press needs KEY[+KEY]".into());
            }
            if trailing_command(&tokens[1..]) {
                return bad("press takes one combo and nothing after it: send one command per line".into());
            }
            let combo = if rest.contains('+') {
                parse_combo(&rest.replace(' ', ""), windows_keys)
            } else {
                parse_combo(tokens[0], windows_keys)
            };
            match combo {
                Some(keys) => cmd("press", args! {"keys" => keys}),
                None => bad(format!("unknown key in {}", repr(&rest))),
            }
        }
        "hold" | "release" => {
            if tokens.is_empty() {
                return bad(format!("{verb} needs KEY"));
            }
            if lower(tokens[0]) == "mouse" {
                let button = tokens.get(1).map_or("left".to_string(), |b| lower(b));
                if !["left", "right", "middle"].contains(&button.as_str()) {
                    return bad(format!("unknown mouse button {}", repr(tokens[1])));
                }
                if tokens.len() > 2 && trailing_command(&tokens[2..]) {
                    return bad(format!(
                        "{verb} mouse takes a button and nothing after it: send one command per line"
                    ));
                }
                return cmd(&verb, args! {"key" => "mouse", "button" => button, "modifier" => false});
            }
            match normalize_key(tokens[0], windows_keys) {
                Some(key) => {
                    if trailing_command(&tokens[1..]) {
                        return bad(format!(
                            "{verb} takes one key and nothing after it: send one command per line"
                        ));
                    }
                    let m = is_modifier(&key);
                    cmd(&verb, args! {"key" => key, "modifier" => m})
                }
                None if verb == "release" && lower(tokens[0]) == "all" => {
                    if trailing_command(&tokens[1..]) {
                        return bad("release all takes nothing after it: send one command per line".into());
                    }
                    cmd("release", args! {"key" => "all"})
                }
                None => bad(format!("unknown key {}", repr(tokens[0]))),
            }
        }
        "wait" => {
            let Some(v) = nums(&tokens, 1) else {
                return bad("wait needs MS".into());
            };
            if !(0..=MAX_WAIT_MS).contains(&v[0]) {
                return bad(format!("wait must be 0-{MAX_WAIT_MS} ms"));
            }
            if trailing_command(&tokens[1..]) {
                return bad("wait takes MS and nothing after it: send one command per line".into());
            }
            cmd("wait", args! {"ms" => v[0]})
        }
        "wait_for" | "wait_gone" => {
            let chars: Vec<char> = rest.chars().collect();
            if chars.is_empty() || (chars[0] != '"' && chars[0] != '\'') {
                return if first_upper(&verb_word) {
                    None
                } else {
                    bad(format!("{verb} needs quoted text: {verb} \"text\" [MS]"))
                };
            }
            if unterminated_quote(&rest) {
                return bad("unterminated quoted string".into());
            }
            let Some(end) = quote_end(&chars) else {
                return bad("unterminated quoted string".into());
            };
            let quoted_part: String = chars[..=end].iter().collect();
            let text_val = strip(&unquote(&quoted_part)).to_string();
            if text_val.is_empty() || len(&text_val) > MAX_WAIT_TEXT_CHARS || !is_printable(&text_val) {
                return bad(format!("{verb} needs 1-{MAX_WAIT_TEXT_CHARS} printable chars"));
            }
            let tail_raw: String = chars[end + 1..].iter().collect();
            let tail = strip(&tail_raw);
            let mut ms = MAX_SEMANTIC_WAIT_MS;
            if !tail.is_empty() {
                let tail_tokens: Vec<&str> = r.sep.split(tail).into_iter().filter(|t| !t.is_empty()).collect();
                if trailing_command(&tail_tokens) {
                    return bad(format!(
                        "{verb} takes \"text\" [MS] and nothing after it: send one command per line"
                    ));
                }
                let Some(v) = nums(&tail_tokens, 1) else {
                    return bad(format!(
                        "{verb} takes quoted text and optional MS (0-{MAX_SEMANTIC_WAIT_MS})"
                    ));
                };
                if tail_tokens.len() != 1 {
                    return bad(format!(
                        "{verb} takes quoted text and optional MS (0-{MAX_SEMANTIC_WAIT_MS})"
                    ));
                }
                if !(0..=MAX_SEMANTIC_WAIT_MS).contains(&v[0]) {
                    return bad(format!("{verb} timeout must be 0-{MAX_SEMANTIC_WAIT_MS} ms"));
                }
                ms = v[0];
            }
            cmd(&verb, args! {"text" => text_val, "ms" => ms})
        }
        "task" => {
            let (sub, tail) = rest.split_once(' ').unwrap_or((rest.as_str(), ""));
            let sub = lower(sub);
            if sub == "add" {
                if unterminated_quote(tail) {
                    return bad("unterminated quoted string".into());
                }
                let t = unquote(tail);
                if t.is_empty() {
                    return bad("task add needs text".into());
                }
                return cmd("task", args! {"op" => "add", "text" => t});
            }
            if sub == "activate" || sub == "done" {
                let tid = strip(tail).trim_matches('"');
                if !r.task_id.is_full(tid) {
                    return bad(format!("task {sub} needs a numeric ID"));
                }
                return cmd("task", args! {"op" => sub, "id" => text::int(tid)?});
            }
            bad("task needs add|activate|done".into())
        }
        _ => None,
    }
}

// ------------------------------------------------------------------ coordinates

pub const PIXELS: &str = "pixels";
pub const NORM1000: &str = "norm1000";

/// 0-1000 grid -> [0, size - 1] pixels (same rule as Gemini computer use).
pub fn grid_to_px(value: i64, size: i64) -> i64 {
    let v = value.clamp(0, GRID - 1);
    ((v as f64 / GRID as f64 * size as f64) as i64).min(size - 1).max(0)
}

/// A width or height on the grid -> pixels, at least 1.
pub fn grid_len_to_px(value: i64, size: i64) -> i64 {
    round(value.clamp(0, GRID) as f64 / GRID as f64 * size as f64).max(1)
}

/// Canonical line for a pointer command (used after a coordinate change).
pub fn format_command(cmd: &Command) -> String {
    if draw::is_any_draw_verb(&cmd.verb) {
        return draw::format_line(cmd);
    }
    let a = |k: &str| cmd.int(k);
    match cmd.verb.as_str() {
        "move" | "double" => format!("{} {} {}", cmd.verb, a("x"), a("y")),
        "click" => {
            let button = cmd.args.get("button").and_then(Value::as_str).unwrap_or("");
            let count = a("count");
            let tail = format!(" {button}") + &if count > 1 { format!(" x{count}") } else { String::new() };
            format!("click {} {}{tail}", a("x"), a("y"))
        }
        "drag" => format!("drag {} {} {} {}", a("x1"), a("y1"), a("x2"), a("y2")),
        "scroll" => format!("scroll {} {} {} {}", a("x"), a("y"), a("dx"), a("dy")),
        v if RECT_VERBS.contains(&v) => format!("{v} {} {} {} {}", a("x"), a("y"), a("w"), a("h")),
        "point_at" => {
            let l = cmd.args.get("label").and_then(Value::as_str).unwrap_or("");
            format!("point {} {}", a("x"), a("y"))
                + &if l.is_empty() {
                    String::new()
                } else {
                    format!(" {}", quote(l))
                }
        }
        _ => cmd.raw.clone(),
    }
}

/// A command written on the 0-1000 grid, in frame pixels.
/// The client refuses a copy region under MIN_COPY_PX pixels either way.
fn copy_too_small(w: i64, h: i64) -> bool {
    w < MIN_COPY_PX || h < MIN_COPY_PX
}

fn copy_too_small_reason() -> String {
    format!("copy needs W and H of at least {MIN_COPY_PX}")
}

pub fn grid_to_frame(cmd: Command, width: i64, height: i64) -> Parsed {
    if draw::is_any_draw_verb(&cmd.verb) {
        return draw::to_frame(cmd, width, height);
    }
    if !is_coord_verb(&cmd.verb) {
        return Parsed::Command(cmd);
    }
    let mut a = cmd.args.clone();
    for (kx, ky) in [("x", "y"), ("x1", "y1"), ("x2", "y2")] {
        if let (Some(x), Some(y)) = (a.get(kx).and_then(Value::as_i64), a.get(ky).and_then(Value::as_i64)) {
            a.insert(kx.into(), json!(grid_to_px(x, width)));
            a.insert(ky.into(), json!(grid_to_px(y, height)));
        }
    }
    if RECT_VERBS.contains(&cmd.verb.as_str()) {
        let w = a.get("w").and_then(Value::as_i64).unwrap_or(0);
        let h = a.get("h").and_then(Value::as_i64).unwrap_or(0);
        let (w, h) = (grid_len_to_px(w, width), grid_len_to_px(h, height));
        a.insert("w".into(), json!(w));
        a.insert("h".into(), json!(h));
        if cmd.verb == "copy" && copy_too_small(w, h) {
            // The same region passes or fails on the grid as in pixels.
            return Parsed::Rejected(Rejected {
                raw: cmd.as_written().to_string(),
                reason: copy_too_small_reason(),
                index: cmd.index,
            });
        }
    }
    let mut out = Command::new(&cmd.verb, a, &cmd.raw, cmd.index);
    out.source = Some(cmd.raw.clone());
    out.raw = format_command(&out);
    Parsed::Command(out)
}

/// A reasoning model's thinking, when the reply text carries it between
/// THINK_OPEN and THINK_CLOSE instead of a separate reasoning field. None of
/// it is the reply: it is skipped whole, never run. A reply whose chat
/// template put THINK_OPEN in the prompt carries only THINK_CLOSE and is read
/// as before (its lines have run by the time the tag arrives).
pub const THINK_OPEN: &str = "<think>";
pub const THINK_CLOSE: &str = "</think>";
pub const THINK_UNCLOSED: &str = "the reply ended inside this thinking block, so nothing after it ran. Keep the thinking short, close it with </think>, then write the command lines";

/// Feed streamed text; get complete, validated commands back immediately.
#[derive(Debug, Clone)]
pub struct LineParser {
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub buffer: String,
    pub count: i64,
    pub in_fence: bool,
    /// Inside a thinking block (THINK_OPEN): not the reply.
    pub thinking: bool,
    pub prose: Vec<String>,
    pub space: String,
    pub elements: Option<Elements>,
    pub windows_keys: bool,
}

impl LineParser {
    pub fn new(
        width: Option<i64>,
        height: Option<i64>,
        space: &str,
        elements: Option<Elements>,
        windows_keys: bool,
    ) -> Result<LineParser, String> {
        if space != PIXELS && space != NORM1000 {
            return Err(format!(
                "unknown coordinate space {}; use one of ('pixels', 'norm1000')",
                repr(space)
            ));
        }
        if space == NORM1000 && !matches!((width, height), (Some(w), Some(h)) if w > 0 && h > 0) {
            let show = |v: Option<i64>| v.map_or("None".to_string(), |v| v.to_string());
            return Err(format!(
                "norm1000 needs the frame width and height, got {}x{}",
                show(width),
                show(height)
            ));
        }
        Ok(LineParser {
            width,
            height,
            buffer: String::new(),
            count: 0,
            in_fence: false,
            thinking: false,
            prose: vec![],
            space: space.into(),
            elements,
            windows_keys,
        })
    }

    pub fn feed(&mut self, chunk: &str) -> Vec<Parsed> {
        self.buffer.push_str(chunk);
        let mut out = vec![];
        while let Some(i) = self.buffer.find('\n') {
            let line = self.buffer[..i].to_string();
            self.buffer = self.buffer[i + 1..].to_string();
            out.extend(self.line(&line));
        }
        out
    }

    pub fn flush(&mut self) -> Vec<Parsed> {
        let line = std::mem::take(&mut self.buffer);
        let mut out = if strip(&line).is_empty() {
            vec![]
        } else {
            self.line(&line)
        };
        if self.thinking {
            // The reply ended inside its thinking (cut off at the output
            // limit, or never closed). Nothing of the block ran; the model is
            // told why, like for any other line it cannot use.
            self.thinking = false;
            out.push(Parsed::Rejected(Rejected {
                raw: THINK_OPEN.into(),
                reason: THINK_UNCLOSED.into(),
                index: self.count,
            }));
            self.count += 1;
        }
        out
    }

    fn line(&mut self, line: &str) -> Vec<Parsed> {
        let mut rest = line;
        while self.thinking || lstrip(rest).starts_with(THINK_OPEN) {
            // Thinking is skipped whole: not run, not rejected, not prose.
            // Text after the closing tag on the same line is read as a line.
            match rest.find(THINK_CLOSE) {
                None => {
                    self.thinking = true;
                    return vec![];
                }
                Some(end) => {
                    self.thinking = false;
                    rest = &rest[end + THINK_CLOSE.len()..];
                }
            }
        }
        let stripped = strip(rest).to_string();
        let mut line = rest.to_string();
        if stripped.starts_with("```") {
            self.in_fence = !self.in_fence;
            let rest = strip(stripped.trim_start_matches('`')).to_string();
            // ```text -> language tag, ignore; ```click 1 2``` -> command
            if rest.is_empty() || res().fence_tag.is_full(&rest) && !is_verb(&lower(&rest)) {
                return vec![];
            }
            line = rest;
        }
        let p = if self.space == NORM1000 {
            let p = parse_line_in(
                &line,
                Some(GRID + 1),
                Some(GRID + 1),
                self.count,
                self.elements.as_ref(),
                self.windows_keys,
                true,
            );
            match p {
                Some(Parsed::Command(c)) => Some(grid_to_frame(c, self.width.unwrap(), self.height.unwrap())),
                other => other,
            }
        } else {
            parse_line(
                &line,
                self.width,
                self.height,
                self.count,
                self.elements.as_ref(),
                self.windows_keys,
            )
        };
        match p {
            None => {
                if !stripped.is_empty() {
                    self.prose.push(stripped);
                }
                vec![]
            }
            Some(p) => {
                self.count += 1;
                vec![p]
            }
        }
    }
}

#[cfg(test)]
mod semantic_wait_tests {
    use super::*;

    #[test]
    fn parses_wait_for_and_wait_gone_with_bounds() {
        let p1 = parse_line("wait_for \"Download complete\"", Some(800), Some(600), 0, None, false);
        match p1 {
            Some(Parsed::Command(c)) => {
                assert_eq!(c.verb, "wait_for");
                assert_eq!(c.args.get("text"), Some(&json!("Download complete")));
                assert_eq!(c.args.get("ms"), Some(&json!(5000)));
            }
            other => panic!("expected wait_for command, got {other:?}"),
        }

        let p2 = parse_line("wait_gone \"Loading...\" 1500", Some(800), Some(600), 1, None, false);
        match p2 {
            Some(Parsed::Command(c)) => {
                assert_eq!(c.verb, "wait_gone");
                assert_eq!(c.args.get("text"), Some(&json!("Loading...")));
                assert_eq!(c.args.get("ms"), Some(&json!(1500)));
            }
            other => panic!("expected wait_gone command, got {other:?}"),
        }

        assert!(matches!(
            parse_line("wait_for \"Saved\" 5001", Some(800), Some(600), 0, None, false),
            Some(Parsed::Rejected(_))
        ));
        assert!(matches!(
            parse_line("wait_for \"\"", Some(800), Some(600), 0, None, false),
            Some(Parsed::Rejected(_))
        ));
        assert!(matches!(
            parse_line("wait_for \"unterminated", Some(800), Some(600), 0, None, false),
            Some(Parsed::Rejected(_))
        ));
        assert!(matches!(
            parse_line(
                "wait_for \"Saved\" 1000 press return",
                Some(800),
                Some(600),
                0,
                None,
                false
            ),
            Some(Parsed::Rejected(_))
        ));
        assert!(matches!(
            parse_line("wait_gone unquoted", Some(800), Some(600), 0, None, false),
            Some(Parsed::Rejected(_))
        ));
        assert_eq!(
            parse_line("Wait_for the page to load", Some(800), Some(600), 0, None, false),
            None
        );
    }
}
