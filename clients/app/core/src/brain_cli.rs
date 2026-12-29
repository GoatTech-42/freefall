//! The brain's own command line, run with the brain's Python: on-device
//! speech models (`speech-model`), per-app notes (`notes --json`) and the
//! update check (`update check --json`) and the key check (`key-check`). The brain stores and checks
//! everything; this only runs the command and reads its answer. Arguments are
//! fixed words plus values placed after `--`, so a note or app name can never
//! become a flag. Mirrors `AppNotesModel`, `SpeechModels` and `UpdateCheck`.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::chatgpt::{self, SignIn};
use crate::keys::Secret;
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

/// What the provider said about a key (`freefall key-check`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeyVerdict {
    Valid,
    /// Accepted, but over a quota or a rate.
    Limited,
    Refused,
    /// No answer to trust: the user decides.
    Unreachable,
    /// A custom base URL could not confirm it.
    NotVerified,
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
        let mut c = self.python(&["-m", "freefall.cli"]);
        c.args(args);
        c
    }

    /// The brain's Python. -I: isolated, as the brain itself; no keys are
    /// handed to these commands.
    fn python(&self, args: &[&str]) -> Command {
        let mut c = Command::new(&self.python);
        c.args(["-I", "-B"]).args(args);
        for k in crate::keys::KEY_NAMES {
            c.env_remove(k);
        }
        crate::brain::drop_foreign_secrets(&mut c);
        // Never flash a console window, as for the brain itself.
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            c.creation_flags(CREATE_NO_WINDOW);
        }
        c
    }

    /// Run to the end (or kill at `timeout`); (exit code, stdout).
    fn run(&self, args: &[&str], timeout: Duration) -> Result<(i32, String), String> {
        self.run_with(args, None, timeout)
    }

    /// [`BrainCli::run`] with one secret line on stdin: never an argument,
    /// which every process on this computer can list.
    fn run_with(&self, args: &[&str], secret: Option<&Secret>, timeout: Duration) -> Result<(i32, String), String> {
        self.finish(self.command(args), secret, timeout)
    }

    fn finish(&self, mut cmd: Command, secret: Option<&Secret>, timeout: Duration) -> Result<(i32, String), String> {
        let mut child = cmd
            .stdin(if secret.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot run the brain's tools ({}): {e}", self.python.display()))?;
        if let (Some(s), Some(mut stdin)) = (secret, child.stdin.take()) {
            // A tool that quit early closes the pipe; its exit says why.
            let _ = writeln!(stdin, "{}", s.expose());
        }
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

    /// Ask the provider whether a key works: one free request, no screen. A
    /// brain without this command cannot say, so the user decides.
    pub fn key_check(&self, vendor: &str, key: &Secret) -> Result<KeyVerdict, String> {
        #[derive(Deserialize)]
        struct Answer {
            verdict: KeyVerdict,
        }
        let (_, out) = self.run_with(&["key-check", "--provider", vendor], Some(key), Duration::from_secs(30))?;
        Ok(serde_json::from_str::<Answer>(out.trim()).map_or(KeyVerdict::Unreachable, |a| a.verdict))
    }

    /// Is the user's Codex CLI there and signed in with ChatGPT?
    pub fn chatgpt_check(&self) -> Result<SignIn, String> {
        let (_, out) = self.codex("status", Duration::from_secs(40))?;
        Ok(chatgpt::sign_in(&out))
    }

    /// The models `provider` can be used with now, for the list in Settings;
    /// None for a provider whose models only its own site lists.
    pub fn provider_models(&self, provider: &str) -> Option<Result<Vec<String>, String>> {
        let word = match provider {
            "chatgpt" => "models",
            "local" => "ollama",
            _ => return None,
        };
        Some(match self.codex(word, Duration::from_secs(60)) {
            Ok((0, out)) => Ok(chatgpt::models(&out)),
            Ok(_) => Err("no list of models was given".into()),
            Err(e) => Err(e),
        })
    }

    fn codex(&self, word: &str, timeout: Duration) -> Result<(i32, String), String> {
        self.finish(self.python(&["-c", chatgpt::SCRIPT, word]), None, timeout)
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

    #[cfg(unix)]
    #[test]
    fn a_key_goes_over_stdin_and_never_into_the_arguments() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("ff-keycheck-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (tool, seen) = (d.join("python"), d.join("seen"));
        let script = |answer: &str| {
            format!(
                "#!/bin/sh\nread -r k\nprintf '%s|%s' \"$*\" \"$k\" > '{}'\necho '{answer}'\n",
                seen.display()
            )
        };
        let write = |answer: &str| {
            std::fs::write(&tool, script(answer)).unwrap();
            std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o700)).unwrap();
        };
        let key = Secret::new("<TEST_KEY>");
        write(r#"{"verdict": "not-verified"}"#);
        let cli = BrainCli::new(&tool);
        assert_eq!(cli.key_check("openai", &key), Ok(KeyVerdict::NotVerified));
        assert_eq!(
            std::fs::read_to_string(&seen).unwrap(),
            "-I -B -m freefall.cli key-check --provider openai|<TEST_KEY>"
        );
        write("usage: freefall [-h]");
        assert_eq!(cli.key_check("openai", &key), Ok(KeyVerdict::Unreachable));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_brain_says_whether_the_chatgpt_plan_can_be_used() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("ff-codex-ask-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        // It answers only the question asked with the brain's own rules.
        let tool = d.join("python");
        std::fs::write(
            &tool,
            "#!/bin/sh\n[ \"$1 $2 $3 $5\" = '-I -B -c status' ] && echo '\"chatgpt\"'\n",
        )
        .unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(BrainCli::new(&tool).chatgpt_check(), Ok(SignIn::Chatgpt));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn only_providers_on_this_computer_have_a_list_of_models() {
        let cli = BrainCli::new(Path::new("freefall-no-such-python"));
        assert!(cli.provider_models("local").unwrap().is_err());
        assert!(cli.provider_models("chatgpt").unwrap().is_err());
        assert!(cli.provider_models("openai").is_none());
    }

    #[test]
    fn notes_answers_parse() {
        let a: NotesAnswer = serde_json::from_str(r#"{"ok": true, "error": null, "app": "Mail", "apps": {"Mail": ["Sign emails with Best, Sam"]}, "enabled": true}"#).unwrap();
        assert_eq!(a.apps["Mail"].len(), 1);
    }
}
