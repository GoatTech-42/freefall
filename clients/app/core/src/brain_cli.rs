//! The brain's own command line, run with the brain's Python: on-device
//! speech models (`speech-model`), per-app notes (`notes --json`) and the
//! update check (`update check --json`). The brain stores and checks
//! everything; this only runs the command and reads its answer. Arguments are
//! fixed words plus values placed after `--`, so a note or app name can never
//! become a flag. Mirrors `AppNotesModel`, `SpeechModels` and `UpdateCheck`.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::models::SPEECH_MODELS;

#[derive(Clone)]
pub struct BrainCli {
    python: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum SpeechRuntime {
    Ready,
    /// The brain's Python lacks the `local-stt` extra.
    NeedsRuntime,
    /// The brain's Python cannot run local speech models.
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpeechStatus {
    pub runtime: SpeechRuntime,
    /// (model id, downloaded and checked)
    pub models: Vec<(String, bool)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NotesAnswer {
    pub ok: bool,
    pub error: Option<String>,
    pub app: Option<String>,
    #[serde(default)]
    pub apps: std::collections::BTreeMap<String, Vec<String>>,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

/// One line of `speech-model install`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum InstallLine {
    Progress { fraction: f64 },
    Ready,
    Error { detail: String },
}

impl InstallLine {
    pub fn parse(line: &str) -> Option<InstallLine> {
        let line = line.trim();
        if line == "ready" {
            Some(InstallLine::Ready)
        } else if let Some(p) = line.strip_prefix("progress ") {
            p.parse::<f64>()
                .ok()
                .filter(|f| f.is_finite())
                .map(|f| InstallLine::Progress {
                    fraction: f.clamp(0.0, 1.0),
                })
        } else {
            line.strip_prefix("error ").map(|d| InstallLine::Error {
                detail: d.chars().take(300).collect(),
            })
        }
    }
}

impl BrainCli {
    pub fn new(python: &Path) -> Self {
        BrainCli {
            python: python.to_path_buf(),
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(&self.python);
        // -I: isolated, as the brain itself; no keys are handed to these commands.
        c.args(["-I", "-B", "-m", "freefall.cli"]).args(args);
        for k in crate::keys::KEY_NAMES {
            c.env_remove(k);
        }
        c
    }

    /// Run to the end (or kill at `timeout`); (exit code, stdout).
    fn run(&self, args: &[&str], timeout: Duration) -> Result<(i32, String), String> {
        let mut child = self
            .command(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot run the brain's tools ({}): {e}", self.python.display()))?;
        let mut out = child.stdout.take().ok_or("no output")?;
        let reader = std::thread::spawn(move || {
            let mut s = String::new();
            let _ = out.by_ref().take(1 << 20).read_to_string(&mut s);
            s
        });
        let end = Instant::now() + timeout;
        let code = loop {
            if let Some(st) = child.try_wait().map_err(|e| e.to_string())? {
                break st.code().unwrap_or(-1);
            }
            if Instant::now() >= end {
                let _ = child.kill();
                let _ = child.wait();
                return Err("the brain's tool did not answer in time".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        Ok((code, reader.join().unwrap_or_default()))
    }

    pub fn speech_status(&self) -> Result<SpeechStatus, String> {
        let (_, out) = self.run(&["speech-model", "status"], Duration::from_secs(30))?;
        Ok(parse_speech_status(&out))
    }

    pub fn speech_remove(&self, model: &str) -> Result<(), String> {
        check_model(model)?;
        let (code, out) = self.run(&["speech-model", "remove", model], Duration::from_secs(30))?;
        if code == 0 {
            Ok(())
        } else {
            Err(out
                .trim()
                .strip_prefix("error ")
                .unwrap_or("could not remove")
                .to_string())
        }
    }

    /// Download one model, reporting progress; `cancel` ends it (the brain
    /// deletes the partial file on SIGTERM). One model at a time is the
    /// caller's rule.
    pub fn speech_install(
        &self,
        model: &str,
        cancel: &Arc<AtomicBool>,
        mut progress: impl FnMut(InstallLine),
    ) -> Result<(), String> {
        check_model(model)?;
        let mut child = self
            .command(&["speech-model", "install", model])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot run the brain's tools: {e}"))?;
        let out = child.stdout.take().ok_or("no output")?;
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let reader = std::thread::spawn(move || {
            for l in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(l).is_err() {
                    break;
                }
            }
        });
        let mut last: Option<InstallLine> = None;
        loop {
            if cancel.load(Ordering::SeqCst) {
                terminate(&mut child);
                let _ = reader.join();
                return Err("cancelled".into());
            }
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(l) => {
                    if let Some(p) = InstallLine::parse(&l) {
                        last = Some(p.clone());
                        progress(p);
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        let _ = child.wait();
        let _ = reader.join();
        match last {
            Some(InstallLine::Ready) => Ok(()),
            Some(InstallLine::Error { detail }) => Err(detail),
            _ => Err("The download stopped. Try again.".into()),
        }
    }

    pub fn notes(&self, action: NotesAction<'_>) -> Result<NotesAnswer, String> {
        let mut args = vec!["notes", "--json"];
        match action {
            NotesAction::List => {}
            NotesAction::Add { app, note } => args.extend(["add", "--", app, note]),
            NotesAction::Remove { app } => args.extend(["remove", "--", app]),
        }
        let (_, out) = self.run(&args, Duration::from_secs(30))?;
        serde_json::from_str(out.trim()).map_err(|_| "The brain did not answer. Try again in a moment.".to_string())
    }

    pub fn chatgpt_check(&self) -> Result<crate::chatgpt::SignIn, String> {
        let (code, out) = self.run(
            &["models", "--provider", "chatgpt", "--login-status", "--json"],
            Duration::from_secs(20),
        )?;
        if code != 0 {
            return Ok(crate::chatgpt::SignIn::Unknown);
        }
        Ok(serde_json::from_str(out.trim()).unwrap_or(crate::chatgpt::SignIn::Unknown))
    }

    /// `models --provider chatgpt --json`: the models the user's ChatGPT plan offers,
    /// through their Codex CLI (id, name, vision, default).
    pub fn codex_models(&self) -> Result<serde_json::Value, String> {
        let (code, out) = self.run(&["models", "--provider", "chatgpt", "--json"], Duration::from_secs(60))?;
        let fail = || "Codex did not list its models. Check that it is signed in (codex login).".to_string();
        if code != 0 {
            return Err(fail());
        }
        let v: serde_json::Value = serde_json::from_str(out.trim()).map_err(|_| fail())?;
        v.get("models").filter(|m| m.is_array()).cloned().ok_or_else(fail)
    }

    /// `update check --json`: one JSON object, status "up-to-date", "available" or "error".
    pub fn update_check(&self) -> Result<serde_json::Value, String> {
        let (_, out) = self.run(&["update", "check", "--json"], Duration::from_secs(40))?;
        serde_json::from_str(out.trim()).map_err(|_| "The update check gave no answer.".to_string())
    }
}

pub enum NotesAction<'a> {
    List,
    Add { app: &'a str, note: &'a str },
    Remove { app: &'a str },
}

fn check_model(model: &str) -> Result<(), String> {
    if SPEECH_MODELS.contains(&model) {
        Ok(())
    } else {
        Err("unknown speech model".into())
    }
}

fn terminate(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        // SIGTERM lets the brain delete the partial download.
        let _ = Command::new("kill").args(["-TERM", &child.id().to_string()]).status();
        let end = Instant::now() + Duration::from_secs(3);
        while Instant::now() < end {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

pub fn parse_speech_status(out: &str) -> SpeechStatus {
    let mut runtime = SpeechRuntime::Ready;
    let mut models = Vec::new();
    for l in out.lines().map(str::trim) {
        match l {
            "unavailable" => runtime = SpeechRuntime::Unavailable,
            "needs-runtime" => runtime = SpeechRuntime::NeedsRuntime,
            _ => {
                if let Some((id, state)) = l.split_once(' ')
                    && SPEECH_MODELS.contains(&id)
                    && matches!(state, "ready" | "missing")
                {
                    models.push((id.to_string(), state == "ready"));
                }
            }
        }
    }
    SpeechStatus { runtime, models }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_lines_are_read_strictly() {
        let s = parse_speech_status("needs-runtime\nparakeet:v3 missing\nwhisper:small ready\nrubbish x\nevil ready\n");
        assert_eq!(s.runtime, SpeechRuntime::NeedsRuntime);
        assert_eq!(
            s.models,
            [("parakeet:v3".to_string(), false), ("whisper:small".to_string(), true)]
        );
        assert_eq!(parse_speech_status("unavailable\n").runtime, SpeechRuntime::Unavailable);
    }

    #[test]
    fn install_lines() {
        assert_eq!(
            InstallLine::parse("progress 0.42"),
            Some(InstallLine::Progress { fraction: 0.42 })
        );
        assert_eq!(
            InstallLine::parse("progress 7"),
            Some(InstallLine::Progress { fraction: 1.0 })
        );
        assert_eq!(InstallLine::parse("progress nan"), None);
        assert_eq!(InstallLine::parse("ready"), Some(InstallLine::Ready));
        assert_eq!(
            InstallLine::parse("error no space left"),
            Some(InstallLine::Error {
                detail: "no space left".into()
            })
        );
        assert_eq!(InstallLine::parse("hello"), None);
    }

    #[test]
    fn only_known_models_are_installed_or_removed() {
        let cli = BrainCli::new(Path::new("/nonexistent/python"));
        let cancel = Arc::new(AtomicBool::new(false));
        assert_eq!(
            cli.speech_install("whisper:../../x", &cancel, |_| {}).unwrap_err(),
            "unknown speech model"
        );
        assert_eq!(cli.speech_remove("--all").unwrap_err(), "unknown speech model");
    }

    #[test]
    fn a_missing_python_says_so() {
        let cli = BrainCli::new(Path::new("/nonexistent/python"));
        assert!(
            cli.notes(NotesAction::List)
                .unwrap_err()
                .contains("cannot run the brain's tools")
        );
    }

    #[test]
    fn notes_answers_parse() {
        let a: NotesAnswer = serde_json::from_str(r#"{"ok": true, "error": null, "app": "Mail", "apps": {"Mail": ["Sign emails with Best, Sam"]}, "enabled": true}"#).unwrap();
        assert_eq!(a.apps["Mail"].len(), 1);
    }
}
