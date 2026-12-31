//! History: the tasks of past runs, kept on this computer only (a JSON file,
//! owner-only, never sent anywhere). The unit is a task with its result lines
//! (the task book: what was planned, what ran, what failed).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use freefall_client_core::typed::without_typed_text;

use crate::bridge::{TaskInfo, TaskState};

const MAX_ENTRIES: usize = 200;
const MAX_LINES: usize = 200;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Unique across runs: start time in ms plus the run's task id.
    pub uid: String,
    pub text: String,
    pub mode: String,
    pub app: Option<String>,
    /// "running", "done", "stopped" or "failed"
    pub state: String,
    pub started_ms: u64,
    pub lines: Vec<String>,
    pub error: Option<String>,
    /// The answer of a task that ended without saying it (files from before have none).
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Clone)]
pub struct History {
    path: Option<PathBuf>,
    entries: Arc<Mutex<Vec<Entry>>>,
    /// Task ids restart each run: this run's start makes uids unique.
    run_ms: u64,
}

impl Entry {
    /// What the file keeps: a request that is itself typing (`type hunter2`)
    /// as its length, that value scrubbed from the result lines, and typed
    /// lines as their lengths. Any other request stays as asked, so it can be
    /// run again (the Mac app's `TaskRecord.persisted`).
    fn persisted(&self) -> Entry {
        let mut values = Vec::new();
        let text: Vec<String> = self.text.split('\n').map(|l| scrub_request(l, &mut values)).collect();
        values.retain(|v| v.chars().count() >= 3);
        values.sort_by_key(|v| std::cmp::Reverse(v.len()));
        let scrub = |s: &String| {
            let s = values.iter().fold(s.clone(), |s, v| s.replace(v.as_str(), &length(v)));
            without_typed_text(&s)
        };
        Entry {
            text: text.join("\n"),
            lines: self.lines.iter().map(scrub).collect(),
            error: self.error.as_ref().map(scrub),
            note: self.note.as_ref().map(scrub),
            ..self.clone()
        }
    }
}

fn length(value: &str) -> String {
    let n = value.chars().count();
    format!("[typed {n} char{}]", if n == 1 { "" } else { "s" })
}

/// One line of a request: `type X`, also after a list mark or a "please", with
/// X as its length (X goes to `values`). "type a reply to Anna" is a task for
/// the model, not a value (the brain's instant.py), and stays.
pub(crate) fn scrub_request(line: &str, values: &mut Vec<String>) -> String {
    let words: Vec<&str> = line.split_whitespace().collect();
    let lower = |i: usize| words.get(i).map(|w| w.to_lowercase()).unwrap_or_default();
    let mark =
        |w: &str| matches!(w, "-" | "*" | "•") || w.strip_suffix(['.', ')']).is_some_and(|n| n.parse::<u8>().is_ok());
    let mut i = usize::from(words.first().is_some_and(|w| mark(w)));
    loop {
        i += match (lower(i).trim_end_matches(','), lower(i + 1).trim_end_matches(',')) {
            ("can" | "could", "you") | ("hey", "freefall") => 2,
            ("please" | "freefall", _) => 1,
            _ => break,
        };
    }
    let articles = ["a", "an", "the", "my", "some", "this", "that", "new"];
    if lower(i) != "type" || i + 1 >= words.len() || articles.contains(&lower(i + 1).as_str()) {
        return line.to_string();
    }
    // The value as written, spaces included: what follows the verb.
    let mut rest = line;
    for _ in 0..=i {
        rest = rest.trim_start();
        rest = &rest[rest.find(char::is_whitespace).unwrap_or(rest.len())..];
    }
    let head = &line[..line.len() - rest.len()];
    let rest = rest.trim();
    let quotes = ['"', '\'', '“', '”', '‘', '’'];
    let value = match rest.strip_prefix(quotes).and_then(|r| r.strip_suffix(quotes)) {
        Some(inside) if !inside.is_empty() => inside,
        _ => rest,
    };
    values.push(value.to_string());
    format!("{head} {}", length(value))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl History {
    pub fn memory() -> Self {
        History {
            path: None,
            entries: Arc::default(),
            run_ms: now_ms(),
        }
    }

    pub fn open(dir: &std::path::Path) -> Self {
        let path = dir.join("history.json");
        let mut entries: Vec<Entry> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        // A task still "running" in the file never finished (the app was closed).
        for e in &mut entries {
            if e.state == "running" {
                e.state = "stopped".into();
            }
        }
        History {
            path: Some(path),
            entries: Arc::new(Mutex::new(entries)),
            run_ms: now_ms(),
        }
    }

    /// Record a task change. Saved when the task is no longer running.
    pub fn record(&self, t: &TaskInfo) {
        let state = match t.state {
            TaskState::Running => "running",
            TaskState::Done => "done",
            TaskState::Stopped => "stopped",
            TaskState::Failed => "failed",
        };
        let uid = format!("{}-{}", self.run_ms, t.id);
        let mut all = self.entries.lock().unwrap();
        let entry = Entry {
            uid: uid.clone(),
            text: t.text.clone(),
            mode: t.mode.to_string(),
            app: t.app.clone(),
            state: state.into(),
            started_ms: now_ms(),
            lines: t.lines.iter().rev().take(MAX_LINES).rev().cloned().collect(),
            error: t.error.clone(),
            note: t.note.clone(),
        };
        match all.iter_mut().find(|e| e.uid == uid) {
            Some(e) => {
                *e = Entry {
                    started_ms: e.started_ms,
                    ..entry
                }
            }
            None => all.push(entry),
        }
        let excess = all.len().saturating_sub(MAX_ENTRIES);
        all.drain(..excess);
        if t.state != TaskState::Running {
            let _ = self.save(&all);
        }
    }

    fn save(&self, all: &[Entry]) -> Result<(), String> {
        let Some(path) = &self.path else { return Ok(()) };
        let kept: Vec<Entry> = all.iter().map(Entry::persisted).collect();
        crate::settings::write_private(path, &serde_json::to_vec(&kept).map_err(|e| e.to_string())?)
    }

    /// Forget one task, in the file too. One that still runs stays: its next
    /// line would bring it back.
    pub fn remove(&self, uid: &str) -> Result<(), String> {
        let mut all = self.entries.lock().unwrap();
        let mut left = all.clone();
        left.retain(|e| e.uid != uid || e.state == "running");
        // Only what is gone from the file is gone from the list.
        self.save(&left)?;
        *all = left;
        Ok(())
    }

    /// This run's part of every uid: a task's uid is `<run>-<task id>`.
    pub fn run(&self) -> u64 {
        self.run_ms
    }

    /// Newest first.
    pub fn list(&self) -> Vec<Entry> {
        let mut v = self.entries.lock().unwrap().clone();
        v.reverse();
        v
    }

    pub fn clear(&self) -> Result<(), String> {
        self.entries.lock().unwrap().clear();
        match &self.path {
            Some(p) => match std::fs::remove_file(p) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e.to_string()),
            },
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: u64, state: TaskState, lines: usize) -> TaskInfo {
        TaskInfo {
            id,
            text: format!("task {id}"),
            mode: "dry-run",
            app: None,
            state,
            lines: (0..lines).map(|i| format!("line {i}")).collect(),
            error: None,
            note: None,
        }
    }

    #[test]
    fn a_task_is_updated_in_place_and_listed_newest_first() {
        let h = History::memory();
        h.record(&task(1, TaskState::Running, 0));
        h.record(&task(1, TaskState::Done, 3));
        h.record(&task(2, TaskState::Failed, 1));
        let l = h.list();
        assert_eq!(l.len(), 2);
        assert_eq!((l[0].text.as_str(), l[0].state.as_str()), ("task 2", "failed"));
        assert_eq!((l[1].state.as_str(), l[1].lines.len()), ("done", 3));
    }

    #[test]
    fn the_file_keeps_typed_text_only_as_its_length() {
        let d = std::env::temp_dir().join(format!("freefall-history-typed-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let h = History::open(&d);
        let done = |id, text: &str, lines: &[&str]| {
            let mut t = task(id, TaskState::Done, 0);
            t.text = text.into();
            t.lines = lines.iter().map(|l| l.to_string()).collect();
            t.note = Some(format!("Finished: {text}"));
            h.record(&t);
        };
        done(
            1,
            "type hunter2 Secret",
            &["task: type hunter2 Secret", "say: typed hunter2 Secret"],
        );
        done(2, "1. open Notes\n2. Please type \"lunch at noon\"", &[]);
        done(3, "sign in", &["log: confirm true: type \"p4ss-word\""]);
        done(4, "type a reply to Anna", &[]);
        let file = std::fs::read_to_string(d.join("history.json")).unwrap();
        for value in ["hunter2", "Secret", "lunch", "p4ss"] {
            assert!(!file.contains(value), "{value} in {file}");
        }
        assert!(
            file.contains("Finished: sign in"),
            "an answer without typed text is kept as it is: {file}"
        );
        // This run still shows the request as asked; a new one shows its length.
        assert_eq!(h.list()[3].text, "type hunter2 Secret");
        let again: Vec<String> = History::open(&d).list().into_iter().map(|e| e.text).collect();
        assert_eq!(
            again,
            [
                "type a reply to Anna",
                "sign in",
                "1. open Notes\n2. Please type [typed 13 chars]",
                "type [typed 14 chars]"
            ]
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_file_from_before_the_answers_still_opens() {
        let d = std::env::temp_dir().join(format!("ff-history-older-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let old = r#"[{"uid":"1-1","text":"a","mode":"guide","app":null,"state":"done","started_ms":1,"lines":[],"error":null}]"#;
        std::fs::write(d.join("history.json"), old).unwrap();
        assert_eq!(History::open(&d).list()[0].note, None);
        assert_eq!(History::open(&d).list().len(), 1);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn one_task_is_forgotten_in_the_file_too_unless_it_runs() {
        let d = std::env::temp_dir().join(format!("ff-history-one-{}", std::process::id()));
        let h = History::open(&d);
        for (id, state) in [(1, TaskState::Done), (2, TaskState::Done), (3, TaskState::Running)] {
            h.record(&task(id, state, 1));
        }
        let uid = |id| format!("{}-{id}", h.run());
        h.remove(&uid(1)).unwrap();
        h.remove(&uid(3)).unwrap();
        h.remove("nothing").unwrap();
        let ids = |h: &History| h.list().into_iter().map(|e| e.uid).collect::<Vec<_>>();
        assert_eq!(ids(&h), [uid(3), uid(2)]);
        assert_eq!(ids(&History::open(&d)), [uid(3), uid(2)]);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn it_is_capped() {
        let h = History::memory();
        for i in 0..(MAX_ENTRIES as u64 + 20) {
            h.record(&task(i, TaskState::Done, 0));
        }
        assert_eq!(h.list().len(), MAX_ENTRIES);
        h.record(&task(999, TaskState::Done, MAX_LINES + 50));
        assert_eq!(h.list()[0].lines.len(), MAX_LINES);
    }

    #[test]
    fn it_persists_finished_tasks_and_a_dead_running_one_becomes_stopped() {
        let d = std::env::temp_dir().join(format!("ff-history-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let h = History::open(&d);
        h.record(&task(1, TaskState::Done, 2));
        h.record(&task(2, TaskState::Running, 0));
        h.record(&task(3, TaskState::Running, 0));
        h.record(&task(3, TaskState::Stopped, 0));
        let again = History::open(&d).list();
        assert_eq!(again.len(), 3);
        h.clear().unwrap();
        assert!(History::open(&d).list().is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }
}
