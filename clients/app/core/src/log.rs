//! A small log for a problem report: when the brain started and ended, and how
//! tasks ended. A release build on Windows has no console, so without it
//! nothing is left of a problem.
//!
//! What may be written is chosen here, not filtered out: times, states and the
//! kind of an error. The brain prints requests, typed text and page text, so of
//! its output only the frames and the class of a crash are kept. Two files of
//! [`CAP`] at most, in the app's data folder, owner-only on Unix.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const CAP: u64 = 512 * 1024;
const LONGEST: usize = 300;

/// Cheap to clone; one that is off writes nothing (`--fake` and tests).
#[derive(Clone, Default)]
pub struct Log(Option<Arc<Mutex<PathBuf>>>);

impl Log {
    /// `dir/freefall.log`; the one before it is `freefall.old.log`.
    pub fn open(dir: &Path) -> Self {
        Log(Some(Arc::new(Mutex::new(dir.join("freefall.log")))))
    }

    pub fn dir(&self) -> Option<PathBuf> {
        Some(self.0.as_ref()?.lock().ok()?.parent()?.to_path_buf())
    }

    /// One line of this app's own words: never a request, typed text or a key.
    pub fn line(&self, text: &str) {
        let Some(path) = self.0.as_ref().and_then(|p| p.lock().ok()) else {
            return;
        };
        // A path in it does not name the user.
        let home = std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_default();
        let text = if home.len() > 1 {
            text.replace(&home, "~")
        } else {
            text.to_string()
        };
        let text: String = text
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(LONGEST)
            .collect();
        // A log that cannot be written never stops the work.
        let _ = append(&path, &format!("{} {text}\n", stamp(now())));
    }

    /// What of the brain's output may be kept, read line by line.
    pub fn brain(&self) -> BrainLines {
        BrainLines {
            log: self.clone(),
            crash: false,
        }
    }
}

fn append(path: &Path, line: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if std::fs::metadata(path).is_ok_and(|m| m.len() + line.len() as u64 > CAP) {
        std::fs::rename(path, path.with_extension("old.log"))?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)?.write_all(line.as_bytes())
}

/// The brain's output on its way to the log: only a crash is written, as the
/// places in the code and the class of the error.
pub struct BrainLines {
    log: Log,
    crash: bool,
}

impl BrainLines {
    pub fn read(&mut self, line: &str) {
        if let Some(kept) = self.kept(line) {
            self.log.line(&format!("brain: {kept}"));
        }
    }

    fn kept(&mut self, line: &str) -> Option<String> {
        let text = line.trim();
        if text == "Traceback (most recent call last):" {
            self.crash = true;
            return Some("crash".into());
        }
        if !self.crash {
            return None;
        }
        if let Some(frame) = text.strip_prefix("File \"") {
            let (file, rest) = frame.split_once("\", line ")?;
            let number: String = rest.chars().take_while(char::is_ascii_digit).collect();
            // The path from the package on: what is before it can name the user.
            let parts: Vec<&str> = file.split(['/', '\\']).collect();
            let from = parts.iter().rposition(|p| *p == "freefall").unwrap_or(parts.len() - 1);
            return Some(format!("at {}:{number}", parts[from..].join("/")));
        }
        // Not indented: the error itself, `package.SomeError: its words`. The words stay out.
        if line.starts_with(char::is_whitespace) || text.is_empty() {
            return None;
        }
        self.crash = false;
        let class = text.split(':').next().unwrap_or("");
        let named = class.chars().all(|c| c.is_ascii_alphanumeric() || "._".contains(c));
        Some(if named { class.to_string() } else { "an error".into() })
    }
}

/// Why a task failed or a brain did not start, without any words from outside.
pub fn kind(error: &str) -> String {
    const KNOWN: [&str; 14] = [
        "cannot reach the brain",
        "brain closed the session",
        "timed out before the task ended",
        "no screen sent",
        "no visible window",
        "no audio",
        "no speech heard",
        "Freefall ran into a problem of its own",
        "cannot start the brain",
        "the brain exited",
        "the brain did not listen",
        "no brain answers",
        "cannot read the stored keys",
        "another program",
    ];
    if let Some(known) = KNOWN.iter().find(|k| error.contains(**k)) {
        return known.to_string();
    }
    // The status code of a provider's refusal, the one number that says a lot.
    let code = error
        .split(|c: char| !c.is_ascii_alphanumeric())
        .find(|w| w.len() == 3 && w.starts_with(['4', '5']) && w.chars().all(|c| c.is_ascii_digit()));
    match code {
        Some(c) => format!("refused with {c}"),
        None => "another reason".into(),
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Weekday, date and time of day in UTC.
fn stamp(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    // Days since 1970 to a date, counted in 400-year eras from 1 March 0000.
    let z = days + 719_468;
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + z.div_euclid(146_097) * 400 + i64::from(month <= 2);
    let weekday = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][(days % 7) as usize];
    let (h, m, s) = (secs / 3600 % 24, secs / 60 % 60, secs % 60);
    format!("{weekday} {year:04}-{month:02}-{day:02} {h:02}:{m:02}:{s:02} UTC")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ff-log-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn times_are_dates_with_their_day() {
        assert_eq!(stamp(0), "Thu 1970-01-01 00:00:00 UTC");
        assert_eq!(stamp(951_782_400), "Tue 2000-02-29 00:00:00 UTC");
        assert_eq!(stamp(1_798_578_961), "Tue 2026-12-29 21:16:01 UTC");
    }

    #[test]
    fn of_the_brains_output_only_a_crash_is_kept_and_none_of_its_words() {
        let d = dir("brain");
        let mut brain = Log::open(&d).brain();
        for l in [
            "task: type hunter2 into the login",
            "cmd 1.0  type \"hunter2\"",
            "ValueError: hunter2",
            "Traceback (most recent call last):",
            "  File \"C:\\Users\\Jane\\brain\\Lib\\site-packages\\freefall\\brain\\loop.py\", line 812, in run",
            "    send(\"hunter2\")",
            "  File \"/home/jane/x/asyncio/runners.py\", line 7, in run",
            "freefall.errors.BadLine: could not type hunter2",
            "say: hunter2",
        ] {
            brain.read(l);
        }
        let file = std::fs::read_to_string(d.join("freefall.log")).unwrap();
        for secret in ["hunter2", "Jane", "jane", "login"] {
            assert!(!file.contains(secret), "{secret} in {file}");
        }
        let kept: Vec<&str> = file.lines().map(|l| l.split_once("UTC ").unwrap().1).collect();
        assert_eq!(
            kept,
            [
                "brain: crash",
                "brain: at freefall/brain/loop.py:812",
                "brain: at runners.py:7",
                "brain: freefall.errors.BadLine"
            ]
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn an_error_is_logged_by_its_kind() {
        assert_eq!(kind("cannot reach the brain at 127.0.0.1"), "cannot reach the brain");
        assert_eq!(kind("provider error: HTTP 429 for \"buy milk\""), "refused with 429");
        assert_eq!(kind("the page says hunter2"), "another reason");
    }

    #[test]
    fn it_stays_small_and_off_means_nothing_is_written() {
        let d = dir("cap");
        let log = Log::open(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("freefall.log"), vec![b'x'; CAP as usize]).unwrap();
        log.line(&"y".repeat(5000));
        let (new, old) = (d.join("freefall.log"), d.join("freefall.old.log"));
        log.line(&std::env::home_dir().unwrap().join("app").display().to_string());
        let file = std::fs::read_to_string(&new).unwrap();
        assert!(
            file.trim_end()
                .ends_with(&format!("UTC ~{}app", std::path::MAIN_SEPARATOR)),
            "{file}"
        );
        assert!(
            std::fs::metadata(&new).unwrap().len() < 400,
            "a new file, and no endless line"
        );
        assert_eq!(std::fs::metadata(&old).unwrap().len(), CAP);
        assert_eq!(log.dir(), Some(d.clone()));
        std::fs::remove_dir_all(&d).unwrap();
        Log::default().line("nothing");
        assert_eq!(Log::default().dir(), None);
    }
}
