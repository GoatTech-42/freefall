//! Typed text stays out of the run's printed log.
//!
//! The client prints its session log when a run ends (confirmations, brain
//! errors), and that output is often kept: a redirect, a terminal's
//! scrollback. A confirmation's summary is the line it asks about, so a
//! `type "..."` line would print the value the user said yes to. Here the
//! text of every type line becomes its length: `type [typed 7 chars]`.
//! The command itself still carries the text to the OS backend.

const QUOTES: [(char, char); 5] = [('"', '"'), ('\'', '\''), ('“', '”'), ('‘', '’'), ('`', '`')];

/// `s` with the text of each `type "..."`, `type #N "..."` and `write "..."`
/// replaced by its length, at least to the last closing quote on that line
/// or, without one, to the end of the line.
pub fn without_typed_text(s: &str) -> String {
    s.split_inclusive('\n').map(line).collect()
}

fn is_quote(ch: char) -> bool {
    QUOTES.iter().any(|q| q.0 == ch || q.1 == ch)
}

fn closing_quote(open: char) -> char {
    QUOTES.iter().find(|q| q.0 == open).map_or(open, |q| q.1)
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

const FREEFALL_SUFFIXES: &[&str] = &[
    " (always asks:",
    " (ok)",
    " (ok,",
    " (denied:",
    " (error:",
    " (refused:",
    " (skipped:",
    " (not drawn:",
    " (the focused element",
    " (password field",
    " (target is ",
    " (field \"",
    " (textfield \"",
    " (textarea \"",
    " (searchfield \"",
    " (combobox \"",
    " (password \"",
    " (button \"",
    " (link \"",
    " (menuitem \"",
    " (cell \"",
    " (row \"",
    " (tab \"",
    " (checkbox \"",
    " (radio \"",
    " (slider \"",
    " (document \"",
    " (terminal \"",
    " (text \"",
    " (image \"",
];

fn is_command_sep(chars: &[char]) -> bool {
    let s: String = chars.iter().collect();
    matches!(s.trim(), ";" | "," | ":" | "then" | "and" | "|")
}

fn is_freefall_suffix(tail: &[char], has_later: bool) -> bool {
    let prefix: String = tail.iter().take(24).collect();
    if !FREEFALL_SUFFIXES.iter().any(|p| prefix.starts_with(p)) {
        return false;
    }
    let mut depth = 0usize;
    let mut in_dq = false;
    let mut i = 1; // tail[0] == ' ', tail[1] == '('
    let mut close_paren = None;
    while i < tail.len() {
        let ch = tail[i];
        if in_dq {
            if ch == '\\' && i + 1 < tail.len() {
                i += 2;
                continue;
            }
            if ch == '"' {
                in_dq = false;
            }
        } else if ch == '"' {
            in_dq = true;
        } else if ch == '(' {
            depth += 1;
        } else if ch == ')' {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                close_paren = Some(i);
                break;
            }
        }
        i += 1;
    }
    let Some(cp) = close_paren else {
        return false;
    };
    if in_dq {
        return false;
    }
    let after = &tail[cp + 1..];
    if has_later {
        is_command_sep(after)
    } else {
        after.iter().all(|c| c.is_whitespace())
    }
}

fn unescaped_quotes(chars: &[char], start: usize, end: usize, close: char, escapes: bool) -> Vec<usize> {
    let mut qs = Vec::new();
    let mut j = start;
    while j < end {
        if escapes && chars[j] == '\\' && j + 1 < end {
            j += 2;
            continue;
        }
        if chars[j] == close {
            qs.push(j);
        }
        j += 1;
    }
    qs
}

fn unescaped_len(chars: &[char], escapes: bool) -> usize {
    if !escapes {
        return chars.len();
    }
    let mut count = 0;
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() && matches!(chars[i + 1], 'n' | 't' | 'r' | '"' | '\'' | '\\') {
            i += 2;
        } else {
            i += 1;
        }
        count += 1;
    }
    count
}

fn line(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut body_end = chars.len();
    if body_end > 0 && chars[body_end - 1] == '\n' {
        body_end -= 1;
    }
    if body_end > 0 && chars[body_end - 1] == '\r' {
        body_end -= 1;
    }
    // Each value is hidden at least to the last closing quote on the line, as
    // the parser reads a command line (`type "a" (ok); type "b"` types
    // `a" (ok); type "b`). The split in `spans` only measures the values
    // inside that span and finds later type lines after it; overlapping spans
    // merge into one.
    let mut groups: Vec<Span> = Vec::new();
    for mut sp in spans(&chars, body_end) {
        if sp.quoted {
            let close = closing_quote(chars[sp.start - 1]);
            if let Some(last) = (sp.start..body_end).rev().find(|&j| chars[j] == close) {
                if last + 1 > sp.tail {
                    sp.val_end = last;
                    sp.tail = last + 1;
                }
            }
        }
        match groups.last_mut() {
            Some(g) if sp.at < g.tail => {
                if sp.tail > g.tail {
                    g.val_end = sp.val_end;
                    g.tail = sp.tail;
                }
            }
            _ => groups.push(sp),
        }
    }
    let mut out = String::with_capacity(s.len());
    let mut pos = 0;
    for g in &groups {
        out.extend(&chars[pos..g.verb_end]);
        let n = unescaped_len(&chars[g.start..g.val_end], g.escapes);
        out.push_str(&format!(" [typed {n} char{}]", if n == 1 { "" } else { "s" }));
        pos = g.tail;
    }
    out.extend(&chars[pos..]);
    out
}

/// One type value: where its verb starts (`at`) and ends, where the value
/// starts and ends, and where the text after it starts.
struct Span {
    at: usize,
    verb_end: usize,
    start: usize,
    val_end: usize,
    tail: usize,
    quoted: bool,
    escapes: bool,
}

/// Each type start on the line with its value read escape-aware (`\"` does
/// not close).
fn spans(chars: &[char], body_end: usize) -> Vec<Span> {
    let mut found = Vec::new();
    let mut i = 0;
    while i < body_end {
        if let Some((verb_end, open)) = type_start(&chars[..body_end], i) {
            let quoted = is_quote(chars[open]);
            let escapes = quoted && chars[open] != '`';
            let start = if quoted { open + 1 } else { open };
            let (val_end, tail) = if !quoted {
                // Unquoted (`type hunter2`): the value is the rest of the line.
                (body_end, body_end)
            } else {
                let close = closing_quote(chars[open]);
                let all_qs = unescaped_quotes(chars, start, body_end, close, escapes);
                if all_qs.is_empty() {
                    (body_end, body_end)
                } else {
                    let q0 = all_qs[0];
                    let (val_end, tail) = if all_qs.len() == 1 {
                        if q0 + 1 >= body_end || !is_word_char(chars[q0 + 1]) {
                            (q0, q0 + 1)
                        } else {
                            (body_end, body_end)
                        }
                    } else {
                        let later = (q0 + 1..body_end)
                            .find(|&k| matches!(type_start(&chars[..body_end], k), Some((_, o)) if is_quote(chars[o])));
                        let has_later = later.is_some();
                        let limit = later.unwrap_or(body_end);
                        let rest_qs_empty = !all_qs[1..].iter().any(|&q| q < limit);
                        let after_q0 = all_qs[1..].iter().copied().find(|&q| q >= limit);
                        let later_owns_quotes = match after_q0 {
                            None => true,
                            Some(q) => {
                                (limit..=q).any(|k| matches!(type_start(&chars[..body_end], k), Some((_, o)) if o == q))
                            }
                        };
                        let tail_slice = &chars[q0 + 1..limit];
                        let can_stop = later_owns_quotes
                            && (is_freefall_suffix(tail_slice, has_later)
                                || (has_later && rest_qs_empty && is_command_sep(tail_slice)));
                        if can_stop {
                            // A balanced Freefall suffix (possibly quoting a field name) or a
                            // clean command separator before a later `type`/`write`: stop at
                            // the first closing quote.
                            (q0, q0 + 1)
                        } else {
                            // Unescaped inner quotes (e.g. `type "alice", "Tr0ub4dor&3"` or
                            // `type "The "big" hunter2: type "yes" ok"`): fail closed to the
                            // last quote on the line so nothing inside leaks.
                            let close_pos = *all_qs.last().unwrap();
                            (close_pos, close_pos + 1)
                        }
                    };
                    (val_end, tail)
                }
            };
            found.push(Span {
                at: i,
                verb_end,
                start,
                val_end,
                tail,
                quoted,
                escapes,
            });
            i = tail;
            continue;
        }
        i += 1;
    }
    found
}

/// At `i`, a `type` or `write` word, an optional `#N`, a space or a colon,
/// then a quote: (where the verb and its `#N` end, where the quote is).
fn type_start(c: &[char], i: usize) -> Option<(usize, usize)> {
    if i > 0 && (c[i - 1].is_alphanumeric() || c[i - 1] == '_') {
        return None;
    }
    let word = ["type", "write"].into_iter().find(|w| {
        let n = w.len();
        i + n <= c.len() && c[i..i + n].iter().collect::<String>().eq_ignore_ascii_case(w)
    })?;
    let mut j = i + word.len();
    if j < c.len() && (c[j].is_alphanumeric() || c[j] == '_') {
        return None;
    }
    let mut verb_end = j;
    // An element id: type #3 "..."
    let mut k = j;
    while k < c.len() && c[k].is_whitespace() {
        k += 1;
    }
    if k < c.len() && c[k] == '#' {
        let mut d = k + 1;
        while d < c.len() && c[d].is_whitespace() {
            d += 1;
        }
        let start = d;
        while d < c.len() && c[d].is_ascii_digit() {
            d += 1;
        }
        if d > start {
            verb_end = d;
            j = d;
        }
    }
    // A space or a colon, so a JSON key ("type": "x") is left alone.
    let mut k = j;
    let mut sep = false;
    while k < c.len() && c[k].is_whitespace() && c[k] != '\n' {
        k += 1;
        sep = true;
    }
    if k < c.len() && c[k] == ':' {
        k += 1;
        sep = true;
        while k < c.len() && c[k].is_whitespace() && c[k] != '\n' {
            k += 1;
        }
    }
    if !sep || k >= c.len() || c[k] == '\n' {
        return None;
    }
    if QUOTES.iter().any(|q| q.0 == c[k] || q.1 == c[k]) {
        return Some((verb_end, k));
    }
    // Unquoted, as the parser also takes it (`type hunter2`, `type: hunter2`):
    // lowercase like a command, where a command line stands, never a value
    // already shown as its length.
    let lowercase = c[i..i + word.len()].iter().collect::<String>() == word;
    (lowercase && c[k] != '[' && at_command(c, i)).then_some((verb_end, k))
}

/// The start of a line (after spaces and bullets) or right after ": ".
fn at_command(c: &[char], i: usize) -> bool {
    let mut j = i;
    while j > 0 && matches!(c[j - 1], ' ' | '\t' | '-' | '*' | '>' | '`') {
        j -= 1;
    }
    j == 0 || c[j - 1] == '\n' || (i >= 2 && c[i - 2] == ':' && c[i - 1] == ' ')
}

#[cfg(test)]
mod tests {
    use super::without_typed_text as w;

    #[test]
    fn type_lines_keep_only_their_length() {
        assert_eq!(
            w("confirm true: type \"hunter2\" (password field)"),
            "confirm true: type [typed 7 chars] (password field)"
        );
        assert_eq!(w("type #4 \"4111 1111 1111 1111\""), "type #4 [typed 19 chars]");
        assert_eq!(w("write: “ok”"), "write [typed 2 chars]");
        // Unquoted, as the parser takes it.
        assert_eq!(w("confirm true: type hunter2x"), "confirm true: type [typed 8 chars]");
        assert_eq!(w("type: hunter2x"), "type [typed 8 chars]");
        assert_eq!(w("type #3 hunter2x\nnext"), "type #3 [typed 8 chars]\nnext");
        assert_eq!(w("- type hunter2x"), "- type [typed 8 chars]");
        assert_eq!(
            w("brain error x: type 'unterminated"),
            "brain error x: type [typed 12 chars]"
        );
        assert_eq!(w("type \"a\"\npress return\n"), "type [typed 1 char]\npress return\n");
    }

    #[test]
    fn multiple_type_lines_confirm_suffixes_escapes_and_crlf() {
        // Second type/write on the same line (different quotes, same quotes, or unterminated).
        assert_eq!(
            w("brain error bad_command: expected type 'str': type \"Tr0ub4dor&3\""),
            "brain error bad_command: expected type [typed 3 chars]: type [typed 11 chars]"
        );
        assert_eq!(
            w("write \"hi\" then type 'hunter2'"),
            "write [typed 2 chars] then type [typed 7 chars]"
        );
        // A value runs at least to the last closing quote on the line, as the
        // parser reads a command line: what lies between two quotes is hidden.
        assert_eq!(
            w("type \"user\" (ok); type \"Tr0ub4dor&3\" (ok)"),
            "type [typed 29 chars] (ok)"
        );
        assert_eq!(w("type \"a\"; type \"hunter2"), "type [typed 17 chars]");
        assert_eq!(w("type \"a\" (field \"X\"); type \"hunter2"), "type [typed 29 chars]");
        // A confirmation summary that quotes the target field is hidden to that quote.
        assert_eq!(
            w("confirm true: type #2 \"4111 1111 1111 1111\" (always asks: payment: field \"Card number\")"),
            "confirm true: type #2 [typed 62 chars])"
        );
        assert_eq!(
            w("confirm true: type \"Tr0ub4\\\"dor\\n3\" (field \"Password\")"),
            "confirm true: type [typed 30 chars])"
        );
        // Unescaped inner quotes fail closed: nothing after an inner quote leaks,
        // even when punctuation, parentheses, or a nested `type` appear inside.
        for (secret, needle) in [
            ("type \"Tr0ub4\"dor\"", "dor"),
            ("type \"foo\" bar\"", "bar"),
            ("type \"foo\" \"bar\"", "bar"),
            ("type \"Tr0ub4\"dor", "dor"),
            ("type \"alice\", \"Tr0ub4dor&3\"", "Tr0ub4dor"),
            ("type \"Dell 27\" (4K) and Dell 32\" (8K), gate code 4417\"", "4417"),
            ("type \"The \"big\" hunter2: type \"yes\" ok\"", "hunter2"),
            ("type \"foo\" (ok), \"Tr0ub4dor&3\"", "Tr0ub4dor"),
            ("type \"foo\" (ok), \"Tr0ub4dor&3\" (bar)", "Tr0ub4dor"),
            ("type \"foo\" (ok) hunter2: type \"yes\"", "hunter2"),
            ("type \"foo\": type 'bar' secret\"", "secret"),
            ("type \"foo\" (always asks: credentials: field \"secret\")\"", "secret"),
        ] {
            let out = w(secret);
            assert!(
                !out.contains(needle) && !out.contains("foo") && !out.contains("alice"),
                "quoted input was not fully redacted"
            );
        }
        // Backtick-quoted values keep backslashes literal (neither unescaped nor escaping closing backtick).
        assert_eq!(w(r"type `a\nb`"), "type [typed 4 chars]");
        assert_eq!(w(r"type `C:\temp\` (ok)"), "type [typed 8 chars] (ok)");
        // Nested `type` text inside a quoted value stays one scrubbed value.
        assert_eq!(w("type \"please type 'hi'\" "), "type [typed 16 chars] ");
        // Windows CRLF line endings stay intact and do not count '\r' as a typed char.
        assert_eq!(w("type hunter2\r\n"), "type [typed 7 chars]\r\n");
        assert_eq!(w("type \"hunter2\"\r\nnext\r\n"), "type [typed 7 chars]\r\nnext\r\n");
    }

    // Each value is hidden at least to the last closing quote on its line; an
    // escape-aware split never shows what lies before that quote.
    #[test]
    fn last_quote_rule_stray_text_after_the_first_closing_quote() {
        assert_eq!(
            w("write \"Zq7secretA\"; Kp4secretB\\\"Zq7secretAKp4secretB"),
            "write [typed 24 chars]Zq7secretAKp4secretB"
        );
    }

    #[test]
    fn last_quote_rule_known_suffix_ending_the_line() {
        assert_eq!(
            w("write \"',Wx9secretC (always asks: credentials: field \" (field \"Zq7secretAKp4secretB\")"),
            "write [typed 76 chars])"
        );
    }

    #[test]
    fn last_quote_rule_whole_value_with_escaped_and_inner_quotes() {
        assert_eq!(
            w("type \"\\\"\"; Kp4secretBKp4secretB and type '\\\""),
            "type [typed 36 chars]"
        );
        assert_eq!(
            w("type '\\''; Kp4secretBKp4secretB and type \"\\'"),
            "type [typed 36 chars]"
        );
    }

    #[test]
    fn other_text_is_left_alone() {
        for s in [
            "press #2 (button \"Send\")",
            "{\"type\": \"object\"}",
            "prototype \"x\"",
            "typed \"x\"",
            "brain error x: the type of the field is unknown",
            "Type the query into the box",
            "type [typed 7 chars]",
            "",
        ] {
            assert_eq!(w(s), s);
        }
    }
}
