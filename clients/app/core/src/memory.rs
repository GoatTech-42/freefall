//! A small local memory of the user's recent tasks and stated preferences, as
//! the Mac app keeps it (`Memory.swift`): same file, `~/.freefall/memory.json`,
//! owner-only. It leaves this computer only inside the planner prompt sent to
//! the model the user chose (`memory.set`).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::history::scrub_request;

const MAX_TASKS: usize = 12;
const MAX_PREFERENCES: usize = 12;
const MAX_ENTRY_CHARS: usize = 200;
/// Well under the brain's limit for `memory.set` (2000).
const MAX_CONTEXT_CHARS: usize = 1500;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub text: String,
    /// UTC, `2026-01-31T09:00:00Z`.
    pub at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Contents {
    pub version: u32,
    pub tasks: Vec<Item>,
    pub preferences: Vec<Item>,
}

#[derive(Clone, Default)]
pub struct Memory {
    path: Option<PathBuf>,
    /// The contents of a memory that is not on disk (tests and `--fake`).
    held: Arc<Mutex<Contents>>,
    on: Arc<std::sync::atomic::AtomicBool>,
}

impl Memory {
    /// Kept only while this run lasts.
    pub fn in_memory() -> Self {
        Self::default()
    }

    /// `~/.freefall/memory.json`, the file the Mac app uses.
    pub fn open_default() -> Self {
        match std::env::home_dir() {
            Some(home) => Self::at(home.join(".freefall").join("memory.json")),
            None => Self::in_memory(),
        }
    }

    pub fn at(path: PathBuf) -> Self {
        Memory {
            path: Some(path),
            ..Self::default()
        }
    }

    /// Off: nothing is recorded and nothing is sent. What is stored stays
    /// until the user clears it.
    pub fn set_on(&self, on: bool) {
        self.on.store(on, std::sync::atomic::Ordering::SeqCst);
    }

    fn is_on(&self) -> bool {
        self.on.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Read every time, so a clear by another program holds.
    pub fn contents(&self) -> Contents {
        match &self.path {
            Some(p) => std::fs::read(p)
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default(),
            None => self.held.lock().unwrap().clone(),
        }
    }

    /// The short context the planner gets; None when off or empty.
    pub fn context(&self) -> Option<String> {
        if !self.is_on() {
            return None;
        }
        let c = self.contents();
        let join = |items: &[Item]| items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>().join(" | ");
        let mut lines = Vec::new();
        if !c.preferences.is_empty() {
            lines.push(format!("Stated preferences: {}", join(&c.preferences)));
        }
        if !c.tasks.is_empty() {
            lines.push(format!("Recent tasks (newest first): {}", join(&c.tasks)));
        }
        let text: String = lines.join("\n").chars().take(MAX_CONTEXT_CHARS).collect();
        Some(text).filter(|t| !t.is_empty())
    }

    /// Record a task the user asked for, plus the preference it states, if any.
    pub fn record(&self, task: &str) {
        if !self.is_on() {
            return;
        }
        let Some(text) = clean(task) else { return };
        let mut held = self.held.lock().unwrap();
        let mut c = match &self.path {
            Some(_) => {
                drop(held);
                let c = self.contents();
                held = self.held.lock().unwrap();
                c
            }
            None => held.clone(),
        };
        c.version = 1;
        let at = utc_now();
        add(&mut c.tasks, text, &at, MAX_TASKS);
        if let Some(p) = stated_preference(task).and_then(clean) {
            add(&mut c.preferences, p, &at, MAX_PREFERENCES);
        }
        match &self.path {
            Some(p) => {
                if let Ok(bytes) = serde_json::to_vec_pretty(&c) {
                    let _ = crate::settings::write_private(p, &bytes);
                }
            }
            None => *held = c,
        }
    }

    pub fn clear(&self) -> Result<(), String> {
        *self.held.lock().unwrap() = Contents::default();
        match &self.path {
            Some(p) => match std::fs::remove_file(p) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            },
            None => Ok(()),
        }
    }
}

fn add(items: &mut Vec<Item>, text: String, at: &str, most: usize) {
    items.retain(|i| i.text.to_lowercase() != text.to_lowercase());
    items.insert(
        0,
        Item {
            text,
            at: at.to_string(),
        },
    );
    items.truncate(most);
}

/// "Remember that I use Arc", "I prefer dark mode", "always reply in French".
fn stated_preference(text: &str) -> Option<&str> {
    let t = text.trim();
    let starts = |p: &str| t.get(..p.len()).is_some_and(|h| h.eq_ignore_ascii_case(p));
    for p in ["remember that ", "remember: ", "remember "] {
        if starts(p) {
            return t.get(p.len()..);
        }
    }
    [
        "i prefer ",
        "i always ",
        "i never ",
        "i like ",
        "i use ",
        "call me ",
        "always ",
        "never ",
        "my name is ",
    ]
    .iter()
    .any(|p| starts(p))
    .then_some(t)
}

/// One line, capped; nothing that looks like a password or key, and typed
/// values as their lengths (as History keeps them).
fn clean(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    if ["password", "passcode", "api key", "secret", "token"]
        .iter()
        .any(|w| lower.contains(w))
    {
        return None;
    }
    let mut typed = Vec::new();
    let scrubbed: Vec<String> = text.lines().map(|l| scrub_request(l, &mut typed)).collect();
    let line = scrubbed
        .join(" ")
        .split_whitespace()
        .filter(|w| !looks_secret(w))
        .collect::<Vec<_>>()
        .join(" ");
    Some(line.chars().take(MAX_ENTRY_CHARS).collect::<String>()).filter(|l| !l.is_empty())
}

fn looks_secret(word: &str) -> bool {
    let core = word.trim_matches(|c: char| c.is_ascii_punctuation());
    core.len() >= 20
        && core.chars().all(|c| c.is_alphanumeric() || "-_./+=".contains(c))
        && core.chars().any(|c| c.is_numeric())
        && core.chars().any(char::is_alphabetic)
}

fn utc_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    utc(secs)
}

/// Seconds since 1970 as `2026-01-31T09:00:00Z` (the civil-from-days method).
fn utc(secs: u64) -> String {
    let z = secs / 86_400 + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    let t = secs % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        t / 3600,
        t / 60 % 60,
        t % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on() -> Memory {
        let m = Memory::in_memory();
        m.set_on(true);
        m
    }

    #[test]
    fn records_tasks_and_stated_preferences_newest_first() {
        let m = on();
        m.record("open Notepad");
        m.record("Remember that I use Arc");
        m.record("open notepad");
        assert_eq!(
            m.context().unwrap(),
            "Stated preferences: I use Arc\nRecent tasks (newest first): open notepad | Remember that I use Arc"
        );
    }

    #[test]
    fn keeps_no_secrets_or_typed_values() {
        let m = on();
        m.record("my password is hunter2");
        m.record("type hunter2");
        m.record("use sk1234567890abcdefghijklmnop now");
        let c = m.context().unwrap();
        assert!(!c.contains("hunter2") && !c.contains("sk1234"), "{c}");
    }

    #[test]
    fn off_records_and_sends_nothing() {
        let m = Memory::in_memory();
        m.record("open Notepad");
        assert_eq!(m.context(), None);
        assert!(m.contents().tasks.is_empty());
        m.set_on(true);
        m.record("open Notepad");
        m.set_on(false);
        assert_eq!(m.context(), None);
    }

    #[test]
    fn is_capped_kept_on_disk_and_cleared() {
        let dir = std::env::temp_dir().join(format!("ff-memory-{}", std::process::id()));
        let m = Memory::at(dir.join("memory.json"));
        m.set_on(true);
        for i in 0..20 {
            m.record(&format!("task {i}"));
        }
        let again = Memory::at(dir.join("memory.json"));
        assert_eq!(again.contents().tasks.len(), MAX_TASKS);
        assert_eq!(again.contents().tasks[0].text, "task 19");
        again.clear().unwrap();
        assert!(m.contents().tasks.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_time_is_written_as_the_mac_app_reads_it() {
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(1_798_736_461), "2026-12-31T17:01:01Z");
    }
}
