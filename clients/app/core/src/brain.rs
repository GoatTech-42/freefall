//! The brain launcher. Mirrors `clients/windows/src/brain.rs`: when nothing
//! listens on the brain's loopback address and a brain Python is found, start
//! it, wait until it listens, and stop it when this app quits (the brain also
//! exits when its stdin closes, so it never outlives a crashed app).
//!
//! The brain only ever listens on 127.0.0.1. Provider keys reach it only as
//! its environment ([`crate::keys::KeyStore::brain_env`]), the owner token
//! only on its stdin; they are never written to its arguments, to a file or
//! to a log, and the brain's own output
//! kept for error messages is not the environment.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::keys::Secret;
use crate::log::{self, Log};
use crate::owner::{OwnerToken, TOKEN_ENV};
use freefall_client_core::owner;

pub const START_WAIT: Duration = Duration::from_secs(60);
/// How long the probe of an address waits (connect, then the handshake and close).
const PROBE_WAIT: Duration = Duration::from_millis(500);
const KEEP_LINES: usize = 200;
/// How long stopping the brain may take: its own clean stop, the kill, and
/// the readers that collect what it printed.
const STOP_WAIT: Duration = Duration::from_secs(5);
/// Of that, how long the brain gets to stop by itself.
const CLEAN_STOP_WAIT: Duration = Duration::from_secs(2);

/// Dev override: a Python that has the brain installed (a venv).
pub const PYTHON_ENV: &str = "FREEFALL_BRAIN_PYTHON";

/// The brain's Python for the app at `exe`, by install layout:
/// - Windows MSI: `<root>\bin\app.exe` -> `<root>\brain\python\python.exe`
/// - Linux AppImage: `<root>/usr/bin/app` -> `<root>/python/bin/python3`
///
/// None outside an install (a cargo build, a copied binary).
pub fn bundled_python(exe: &Path) -> Option<PathBuf> {
    let bin = exe.parent()?;
    let windows = bin.parent()?.join("brain").join("python").join("python.exe");
    let appimage = bin.parent()?.parent()?.join("python").join("bin").join("python3");
    [windows, appimage].into_iter().find(|p| p.is_file())
}

/// The brain's Python in the app's resource folder (Tauri bundles: MSI and
/// NSIS put it next to the program, deb and rpm under `/usr/lib/<name>`, an
/// AppImage inside its mount, a dmg in `Contents/Resources`): `brain/python`.
pub fn resource_python(resource_dir: &Path) -> Option<PathBuf> {
    let base = resource_dir.join("brain").join("python");
    [base.join("python.exe"), base.join("bin").join("python3")]
        .into_iter()
        .find(|p| p.is_file())
}

/// The Python to use: the dev override, else the one in the app's resource
/// folder, else one in the older install layouts.
pub fn find_python(exe: &Path, resource_dir: Option<&Path>, get: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    get(PYTHON_ENV)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| resource_dir.and_then(resource_python))
        .or_else(|| bundled_python(exe))
}

/// Secrets the brain never uses, by the names the tools of those services
/// give them: the well-known ones, not every one there is. The brain reads pages and runs model output, so it does not hold
/// what it has no use for.
const FOREIGN_SECRETS: [&str; 47] = [
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "AZURE_CLIENT_SECRET",
    "BITBUCKET_TOKEN",
    "CARGO_REGISTRY_TOKEN",
    "CLOUDFLARE_API_KEY",
    "CLOUDFLARE_API_TOKEN",
    "DATABASE_URL",
    "DD_API_KEY",
    "DIGITALOCEAN_ACCESS_TOKEN",
    "DISCORD_TOKEN",
    "DOCKER_PASSWORD",
    "FLY_API_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GH_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
    "GITHUB_PAT",
    "GITHUB_TOKEN",
    "GITLAB_TOKEN",
    "HEROKU_API_KEY",
    "HF_TOKEN",
    "HUGGINGFACEHUB_API_TOKEN",
    "HUGGING_FACE_HUB_TOKEN",
    "JIRA_API_TOKEN",
    "LINEAR_API_KEY",
    "MONGODB_URI",
    "MYSQL_PWD",
    "NETLIFY_AUTH_TOKEN",
    "NODE_AUTH_TOKEN",
    "NOTION_API_KEY",
    "NPM_TOKEN",
    "NUGET_API_KEY",
    "PGPASSWORD",
    "PYPI_TOKEN",
    "REDIS_URL",
    "SENDGRID_API_KEY",
    "SENTRY_AUTH_TOKEN",
    "SLACK_BOT_TOKEN",
    "SLACK_TOKEN",
    "STRIPE_SECRET_KEY",
    "SUPABASE_ACCESS_TOKEN",
    "SUPABASE_SERVICE_ROLE_KEY",
    "TELEGRAM_BOT_TOKEN",
    "TWILIO_AUTH_TOKEN",
    "TWINE_PASSWORD",
    "VAULT_TOKEN",
    "VERCEL_TOKEN",
];

/// Start `cmd` without them. Everything else stays, provider keys the user set
/// among it, and so does a name the user's own settings file reads a key from.
pub fn drop_foreign_secrets(cmd: &mut Command) {
    let named = std::env::home_dir()
        .map(|h| h.join(".config").join("freefall").join("config.toml"))
        .and_then(|p| std::fs::read(p).ok())
        .unwrap_or_default();
    for name in foreign_secrets(&String::from_utf8_lossy(&named)) {
        cmd.env_remove(name);
    }
}

fn foreign_secrets(settings_file: &str) -> impl Iterator<Item = &'static str> {
    let words: Vec<&str> = settings_file
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .collect();
    let keep: Vec<bool> = FOREIGN_SECRETS.iter().map(|n| words.contains(n)).collect();
    FOREIGN_SECRETS
        .into_iter()
        .zip(keep)
        .filter(|(_, k)| !k)
        .map(|(n, _)| n)
}

/// The brain command on `addr`, with `env` as its provider keys and `extra`
/// validated arguments (provider, speech model; see `Settings::brain_args`).
pub fn command(python: &Path, addr: SocketAddr, env: &[(String, Secret)], extra: &[String]) -> Command {
    let mut cmd = Command::new(python);
    // -I: isolated, so user site-packages and PYTHONPATH cannot load code into the brain.
    // -X utf8: what it prints is read as UTF-8, whatever the code page.
    cmd.args(["-I", "-B", "-X", "utf8", "-m", "freefall.cli", "serve", "--host"])
        .arg(addr.ip().to_string())
        .arg("--port")
        .arg(addr.port().to_string())
        .args(extra)
        // A key that was only in the environment this app was started from
        // never sends voice or the safety check to its company. A key saved
        // in the app names its company (`KeyStore::brain_env` lists those),
        // as Settings say (`Settings::speech`).
        .arg("--only-named-hosted")
        // The brain this app starts serves this app only, and the proof of its
        // owner token is what lets it honour the user's Drive consent. It goes
        // over stdin (`StartedBrain::start_with_token`): other programs of the
        // user can read a process's arguments and environment.
        .arg("--owner-token-stdin")
        .env("FREEFALL_EXIT_WITH_APP", "1")
        .env_remove(TOKEN_ENV);
    drop_foreign_secrets(&mut cmd);
    for (k, v) in env {
        cmd.env(k, v.expose());
    }
    // Never flash a console window when the GUI app starts its bundled brain.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

pub fn listening(addr: SocketAddr) -> bool {
    TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok()
}

/// A brain this app started. Dropping it stops the brain.
pub struct StartedBrain {
    child: Child,
    output: Arc<Mutex<Vec<String>>>,
    readers: Vec<JoinHandle<()>>,
}

impl StartedBrain {
    pub fn start(cmd: Command, addr: SocketAddr, wait: Duration) -> Result<Self, String> {
        Self::start_with_token(cmd, addr, wait, None, &Log::default())
    }

    /// [`StartedBrain::start`], with the owner token for a brain that reads
    /// it from its stdin.
    pub fn start_with_token(
        mut cmd: Command,
        addr: SocketAddr,
        wait: Duration,
        token: Option<&str>,
        log: &Log,
    ) -> Result<Self, String> {
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            // The program path only: never the environment.
            .map_err(|e| format!("cannot start the brain ({}): {e}", cmd.get_program().to_string_lossy()))?;
        let output = Arc::new(Mutex::new(Vec::new()));
        let mut readers = Vec::new();
        if let Some(out) = child.stdout.take() {
            readers.push(read_lines(out, output.clone(), log));
        }
        if let Some(err) = child.stderr.take() {
            readers.push(read_lines(err, output.clone(), log));
        }
        let mut brain = StartedBrain { child, output, readers };
        if let (Some(token), Some(stdin)) = (token, brain.child.stdin.as_mut()) {
            // A brain that is already gone cannot read it: the loop below says why.
            let _ = stdin.write_all(format!("{token}\n").as_bytes());
        }
        let start = Instant::now();
        loop {
            if let Ok(Some(status)) = brain.child.try_wait() {
                brain.stop();
                return Err(format!(
                    "the brain exited ({}) before it listened on {addr}.{}",
                    describe(status),
                    brain.printed()
                ));
            }
            if listening(addr) {
                return Ok(brain);
            }
            if start.elapsed() >= wait {
                brain.stop();
                return Err(format!(
                    "the brain did not listen on {addr} within {} s, so it was stopped.{}",
                    wait.as_secs(),
                    brain.printed()
                ));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// When the brain has exited since it started: why, with its output.
    pub fn exited(&mut self) -> Option<String> {
        let status = self.child.try_wait().ok().flatten()?;
        self.stop();
        Some(format!(
            "the brain exited ({}) while the app ran.{}",
            describe(status),
            self.printed()
        ))
    }

    /// Stop the brain and collect the rest of its output. Safe to repeat.
    fn stop(&mut self) {
        if let Some(why) = self.stop_within(STOP_WAIT) {
            eprintln!("freefall: {why}");
        }
    }

    /// Stop the brain, waiting at most `wait` in all for it to exit and for
    /// its output to close. `Some(why)` when something did not stop in time:
    /// a kill that did not land, or a process the brain started that still
    /// holds its output open after the brain is gone.
    ///
    /// Both waits are real: a brain wedged in the kernel, and a checker the
    /// brain started that inherited its pipes, outlive the brain itself.
    /// Waiting for either forever hangs the client on quit, with nothing on
    /// screen and no way out but closing the terminal.
    fn stop_within(&mut self, wait: Duration) -> Option<String> {
        let pid = self.child.id();
        let start = Instant::now();
        let deadline = start + wait;
        // Closing stdin asks the brain to stop: it lets go of what it holds
        // and removes its control file. Then, or when it does not, the kill.
        drop(self.child.stdin.take());
        let clean = start + CLEAN_STOP_WAIT.min(wait / 2);
        while Instant::now() < clean && matches!(self.child.try_wait(), Ok(None)) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) | Err(_) => break,
                Ok(None) if Instant::now() >= deadline => {
                    return Some(format!(
                        "the brain (pid {pid}) did not stop within {} s; it may still be running",
                        wait.as_secs()
                    ));
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        // A reader ends when its pipe closes. A process the brain started
        // can keep that pipe open after the brain is gone, so the join gets
        // the rest of the deadline: the client stops waiting and says so.
        let readers = std::mem::take(&mut self.readers);
        if readers.is_empty() {
            return None;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for reader in readers {
                let _ = reader.join();
            }
            let _ = tx.send(());
        });
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(()) => None,
            Err(_) => Some(format!(
                "the brain's output was still open {} s after it stopped: a process it started is holding it",
                wait.as_secs()
            )),
        }
    }

    fn printed(&self) -> String {
        let lines = self.output.lock().unwrap_or_else(|e| e.into_inner());
        if lines.is_empty() {
            return " It printed nothing.".into();
        }
        let mut text = String::from(" Its output:");
        for line in lines.iter() {
            text.push_str("\nbrain: ");
            text.push_str(line);
        }
        text
    }
}

impl Drop for StartedBrain {
    fn drop(&mut self) {
        self.stop();
    }
}

fn read_lines(stream: impl Read + Send + 'static, output: Arc<Mutex<Vec<String>>>, log: &Log) -> JoinHandle<()> {
    let mut kept = log.brain();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stream);
        let mut buf = Vec::new();
        loop {
            let more = matches!(reader.read_until(b'\n', &mut buf), Ok(n) if n > 0);
            // A pipe that breaks in the middle of a line leaves its start in
            // `buf`: often the brain's last words.
            if !buf.is_empty() {
                let line = String::from_utf8_lossy(&buf).trim_end().to_string();
                buf.clear();
                kept.read(&line);
                let mut lines = output.lock().unwrap_or_else(|e| e.into_inner());
                lines.push(line);
                if lines.len() > KEEP_LINES {
                    lines.remove(0);
                }
            }
            if !more {
                break;
            }
        }
    })
}

fn describe(status: ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("exit code {code}"),
        None => "stopped by a signal".into(),
    }
}

/// What the UI shows for the brain connection.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum BrainStatus {
    /// A start is in progress (the launcher holds the brain while it waits).
    Checking,
    /// Something answers at the address (a brain the user started).
    Connected,
    /// This app started the brain and it answers.
    Started,
    /// Nothing answers; `detail` says why (English, from the launcher).
    Disconnected { detail: String },
}

/// Owns the brain this app started, if any. Quit calls [`BrainManager::shutdown`].
pub struct BrainManager {
    url: String,
    addr: SocketAddr,
    started: Option<StartedBrain>,
    last_error: Option<String>,
    /// The token of the brain this app started, None for a brain someone else runs.
    owner: Option<OwnerToken>,
    /// Said when the asked port was held by another program and the brain moved.
    moved: Option<String>,
    log: Log,
}

impl BrainManager {
    pub fn new(url: &str) -> Result<Self, String> {
        let addr = freefall_client_core::transport::loopback_addr(url)?;
        Ok(BrainManager {
            url: url.to_string(),
            addr,
            started: None,
            last_error: None,
            owner: None,
            moved: None,
            log: Log::default(),
        })
    }

    /// Starts and ends of the brain go to `log`.
    pub fn with_log(mut self, log: Log) -> Self {
        self.log = log;
        self
    }

    /// The brain this app started has ended by itself: remember why.
    fn look(&mut self) {
        if let Some(why) = self.started.as_mut().and_then(StartedBrain::exited) {
            self.started = None;
            // Up to its own output, which can hold anything.
            self.log.line(why.split(" Its output:").next().unwrap_or_default());
            self.last_error = Some(why);
        }
    }

    /// The owner token, while the brain this app started is the one answering.
    pub fn owner(&self) -> Option<OwnerToken> {
        self.started.as_ref().and(self.owner.clone())
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// Start a brain when nothing answers and `python` is known. `env` is read
    /// only when a brain is actually started.
    pub fn ensure(
        &mut self,
        python: Option<&Path>,
        env: impl FnOnce() -> Result<Vec<(String, Secret)>, String>,
        extra: &[String],
        wait: Duration,
    ) -> BrainStatus {
        self.look();
        // Our own brain: it says "owner-only", as one another app started.
        if self.started.is_some() {
            if matches!(
                owner::listener(self.addr, PROBE_WAIT),
                owner::Listener::OwnerOnly | owner::Listener::Freefall
            ) {
                return BrainStatus::Started;
            }
            self.shutdown(); // it no longer answers: free its port first
        }
        // What holds the address (the client core's probe, as the command-line
        // clients): a Freefall brain is used; another program is not talked to,
        // and our brain starts on the next free port instead.
        let place = match owner::place(self.addr, &|a| owner::listener(a, PROBE_WAIT)) {
            Ok(p) => p,
            Err(e) => return self.down(&e),
        };
        match place {
            owner::Place::Use(_) => return BrainStatus::Connected,
            owner::Place::Start { addr, moved } => {
                if addr != self.addr {
                    self.addr = addr;
                    self.url = owner::url(addr);
                }
                self.moved = moved;
            }
        }
        let Some(python) = python else {
            return self.down(
                "no brain answers and no bundled brain was found (set FREEFALL_BRAIN_PYTHON for a development brain)",
            );
        };
        let env = match env() {
            Ok(e) => e,
            Err(e) => return self.down(&format!("cannot read the stored keys: {e}")),
        };
        let token = match OwnerToken::new() {
            Ok(t) => t,
            Err(e) => return self.down(&e),
        };
        let cmd = command(python, self.addr, &env, extra);
        match StartedBrain::start_with_token(cmd, self.addr, wait, Some(token.expose()), &self.log) {
            Ok(b) => {
                self.log.line(&format!("the brain answers on {}", self.addr));
                self.started = Some(b);
                self.owner = Some(token);
                self.last_error = None;
                BrainStatus::Started
            }
            Err(e) => self.down(&e),
        }
    }

    /// A passive check (no start): is something answering now?
    pub fn status(&mut self) -> BrainStatus {
        self.look();
        match owner::listener(self.addr, PROBE_WAIT) {
            owner::Listener::Freefall | owner::Listener::OwnerOnly if self.started.is_some() => BrainStatus::Started,
            owner::Listener::Freefall => BrainStatus::Connected,
            owner::Listener::OwnerOnly => BrainStatus::Disconnected {
                detail: format!(
                    "the brain on {} belongs to another Freefall session and serves only that one",
                    self.addr
                ),
            },
            owner::Listener::Other => BrainStatus::Disconnected {
                detail: format!(
                    "another program (not a Freefall brain) answers on {}; Freefall does not talk to it",
                    self.addr
                ),
            },
            owner::Listener::Nothing | owner::Listener::Kept => BrainStatus::Disconnected {
                detail: self.last_error.clone().unwrap_or_else(|| "nothing answers".into()),
            },
        }
    }

    /// The note to show when the brain moved to another port.
    pub fn moved_note(&self) -> Option<&str> {
        self.moved.as_deref()
    }

    fn down(&mut self, detail: &str) -> BrainStatus {
        self.log.line(&format!("no brain: {}", log::kind(detail)));
        self.last_error = Some(detail.to_string());
        BrainStatus::Disconnected {
            detail: detail.to_string(),
        }
    }

    /// Stop the brain this app started. A brain the user started is left alone.
    pub fn shutdown(&mut self) {
        self.started = None; // Drop stops it
        self.owner = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn free_addr() -> SocketAddr {
        TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap()
    }

    #[test]
    fn python_is_found_by_install_layout_or_override() {
        let root = std::env::temp_dir().join(format!("ff-app-layout-{}", std::process::id()));
        let win = root.join("brain/python");
        let img = root.join("python/bin");
        std::fs::create_dir_all(&win).unwrap();
        std::fs::create_dir_all(&img).unwrap();
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::create_dir_all(root.join("usr/bin")).unwrap();
        let none = |_: &str| None;
        let msi = root.join("bin/freefall-app.exe");
        let apx = root.join("usr/bin/freefall-app");
        assert_eq!(find_python(&msi, None, &none), None);
        std::fs::write(win.join("python.exe"), b"").unwrap();
        std::fs::write(img.join("python3"), b"").unwrap();
        assert_eq!(find_python(&msi, None, &none), Some(win.join("python.exe")));
        assert_eq!(find_python(&apx, None, &none), Some(img.join("python3")));
        // A Tauri bundle: the resource folder holds brain/python.
        assert_eq!(resource_python(&root), Some(win.join("python.exe")));
        assert_eq!(
            find_python(Path::new("x"), Some(&root), &none),
            Some(win.join("python.exe"))
        );
        let over = |k: &str| (k == PYTHON_ENV).then(|| img.join("python3").to_string_lossy().into_owned());
        assert_eq!(find_python(Path::new("x"), None, &over), Some(img.join("python3")));
        let missing = |k: &str| (k == PYTHON_ENV).then(|| "/no/such/python".to_string());
        assert_eq!(find_python(Path::new("x"), None, &missing), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_command_is_loopback_isolated_and_carries_keys_only_as_env() {
        let addr: SocketAddr = "127.0.0.1:8799".parse().unwrap();
        let env = vec![("OPENAI_API_KEY".to_string(), Secret::new("<KEY>"))];
        let cmd = command(Path::new("python"), addr, &env, &[]);
        let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(
            args,
            [
                "-I",
                "-B",
                "-X",
                "utf8",
                "-m",
                "freefall.cli",
                "serve",
                "--host",
                "127.0.0.1",
                "--port",
                "8799",
                "--only-named-hosted",
                "--owner-token-stdin"
            ]
        );
        assert!(!args.iter().any(|a| a.contains("<KEY>")), "no key in arguments");
        let envs: Vec<_> = cmd.get_envs().collect();
        assert!(envs.contains(&("OPENAI_API_KEY".as_ref(), Some("<KEY>".as_ref()))));
        assert!(envs.contains(&("FREEFALL_EXIT_WITH_APP".as_ref(), Some("1".as_ref()))));
        assert!(
            envs.contains(&("FREEFALL_OWNER_TOKEN".as_ref(), None)),
            "never a stale one"
        );
    }

    #[test]
    fn a_non_loopback_brain_is_refused() {
        assert!(BrainManager::new("ws://example.com:8765/v1/session").is_err());
    }

    /// A stand-in Freefall brain: upgrades the probe, then closes it with 1008
    /// (`server/__init__.py`), as the client core's probe expects.
    fn stand_in_brain(reason: &'static str, probes: usize) -> (TcpListener, std::thread::JoinHandle<()>) {
        use tungstenite::protocol::frame::coding::CloseCode;
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let serve = l.try_clone().unwrap();
        let t = std::thread::spawn(move || {
            for _ in 0..probes {
                let Ok((s, _)) = serve.accept() else { return };
                let Ok(mut ws) = tungstenite::accept(s) else { continue };
                let frame = tungstenite::protocol::CloseFrame {
                    code: CloseCode::Policy,
                    reason: reason.into(),
                };
                let _ = ws.close(Some(frame));
                let _ = ws.read();
            }
        });
        (l, t)
    }

    #[test]
    fn a_running_freefall_brain_is_used_and_not_stopped() {
        let (l, t) = stand_in_brain("expected /v1/session", 1);
        let url = format!("ws://{}/v1/session", l.local_addr().unwrap());
        let mut m = BrainManager::new(&url).unwrap();
        let st = m.ensure(
            None,
            || panic!("keys are not read when a brain already answers"),
            &[],
            START_WAIT,
        );
        assert_eq!(st, BrainStatus::Connected);
        assert!(m.owner().is_none(), "a brain we did not start proves nothing");
        m.shutdown();
        assert!(listening(l.local_addr().unwrap()), "someone else's brain stays");
        drop(l);
        let _ = t.join();
    }

    #[test]
    fn a_brain_another_app_started_is_not_used_and_ours_moves() {
        let (l, t) = stand_in_brain("owner-only", 2);
        let url = format!("ws://{}/v1/session", l.local_addr().unwrap());
        let mut m = BrainManager::new(&url).unwrap();
        match m.status() {
            BrainStatus::Disconnected { detail } => assert!(detail.contains("another Freefall session"), "{detail}"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            m.ensure(None, || Ok(vec![]), &[], START_WAIT),
            BrainStatus::Disconnected { .. }
        ));
        assert_ne!(m.url(), url, "our brain goes to another port");
        assert!(m.moved_note().unwrap().contains("another Freefall session"));
        t.join().unwrap();
    }

    #[test]
    fn another_program_on_the_port_is_not_talked_to_and_our_brain_moves() {
        // A listener that is no brain (it never upgrades the probe).
        let other = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = other.local_addr().unwrap();
        let url = format!("ws://{addr}/v1/session");
        let mut m = BrainManager::new(&url).unwrap();
        match m.status() {
            BrainStatus::Disconnected { detail } => assert!(detail.contains("another program"), "{detail}"),
            other => panic!("{other:?}"),
        }
        // No Python to start: the place was chosen (the next port), and the reason is the missing brain.
        match m.ensure(None, || Ok(vec![]), &[], START_WAIT) {
            BrainStatus::Disconnected { detail } => assert!(detail.contains("FREEFALL_BRAIN_PYTHON"), "{detail}"),
            other => panic!("{other:?}"),
        }
        assert_ne!(m.url(), url, "the brain's URL moved off the other program's port");
        assert!(m.moved_note().unwrap().contains("used by another program"));
        drop(other);
    }

    #[test]
    fn no_brain_and_no_python_says_so() {
        let url = format!("ws://{}/v1/session", free_addr());
        let mut m = BrainManager::new(&url).unwrap();
        match m.ensure(None, || Ok(vec![]), &[], START_WAIT) {
            BrainStatus::Disconnected { detail } => assert!(detail.contains("FREEFALL_BRAIN_PYTHON")),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn secrets_of_other_services_stay_out_of_the_brain() {
        let key = vec![("OPENAI_API_KEY".to_string(), Secret::new("k"))];
        let cmd = command(Path::new("python"), free_addr(), &key, &[]);
        let env: Vec<_> = cmd
            .get_envs()
            .map(|(k, v)| (k.to_str().unwrap(), v.is_some()))
            .collect();
        for gone in [
            "AWS_SECRET_ACCESS_KEY",
            "GITHUB_TOKEN",
            "GH_TOKEN",
            "NPM_TOKEN",
            "HF_TOKEN",
        ] {
            assert!(env.contains(&(gone, false)), "{gone} is taken out");
        }
        assert!(env.contains(&("OPENAI_API_KEY", true)));
        // A key the brain has a use for is never on the list, however it is set.
        for used in crate::keys::KEY_NAMES.iter().copied().chain([
            "CLAUDE_API_KEY",
            "GOOGLE_API_KEY",
            "DEEPSEEK_API_KEY",
            "AI_GATEWAY_API_KEY",
            "OPENAI_COMPATIBLE_API_KEY",
            "OLLAMA_API_KEY",
            "TYPESAFE_API_KEY",
            "LIQUID_API_KEY",
            "DASHSCOPE_API_KEY",
            "FREEFALL_DEXTER_KEY",
        ]) {
            assert!(!FOREIGN_SECRETS.contains(&used), "{used}");
        }
    }

    #[test]
    fn a_name_in_the_users_settings_file_is_kept() {
        let file = "[keys]\nopenai-compatible = [\"GITHUB_TOKEN\"]\n";
        let gone: Vec<_> = foreign_secrets(file).collect();
        assert!(!gone.contains(&"GITHUB_TOKEN") && gone.contains(&"GH_TOKEN"));
        assert_eq!(gone.len(), FOREIGN_SECRETS.len() - 1);
    }

    #[test]
    fn a_missing_program_names_only_the_program() {
        let env = vec![("OPENAI_API_KEY".to_string(), Secret::new("<KEY>"))];
        let cmd = command(Path::new("freefall-no-such-python"), free_addr(), &env, &[]);
        let err = StartedBrain::start(cmd, free_addr(), START_WAIT).err().unwrap();
        assert!(
            err.starts_with("cannot start the brain (freefall-no-such-python):"),
            "{err}"
        );
        assert!(!err.contains("<KEY>"));
    }

    #[cfg(unix)]
    fn sh(script: &str) -> Command {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]);
        cmd
    }

    #[test]
    fn a_pipe_that_breaks_keeps_the_start_of_the_last_line() {
        struct Broken(&'static [u8]);
        impl Read for Broken {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                match self.0.read(buf)? {
                    0 => Err(std::io::ErrorKind::BrokenPipe.into()),
                    n => Ok(n),
                }
            }
        }
        let output = Arc::new(Mutex::new(Vec::new()));
        read_lines(Broken(b"note: ready\nerror: no mem"), output.clone(), &Log::default())
            .join()
            .unwrap();
        assert_eq!(*output.lock().unwrap(), ["note: ready", "error: no mem"]);
    }

    #[cfg(unix)]
    #[test]
    fn stdin_stays_open_after_the_token_line() {
        // The brain exits when its stdin closes, so the pipe must outlive the
        // token. This stand-in exits then too, and first cleans up.
        let addr = free_addr();
        let marker = std::env::temp_dir().join(format!("freefall-clean-app-{}-{}", std::process::id(), addr.port()));
        let script = format!(
            "exec python3 -c 'import socket, sys; print(\"note: token\", sys.stdin.readline().strip(), flush=True); \
             s = socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); \
             s.bind((\"127.0.0.1\", {})); s.listen(); sys.stdin.read(); open(\"{}\", \"w\").close()'",
            addr.port(),
            marker.display()
        );
        let token = "a".repeat(64);
        let mut brain = StartedBrain::start_with_token(
            sh(&script),
            addr,
            Duration::from_secs(20),
            Some(&token),
            &Log::default(),
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(brain.exited(), None, "stdin closed while the run was on");
        assert!(brain.printed().contains(&format!("note: token {token}")));
        drop(brain);
        assert!(marker.is_file(), "the brain was killed before it could clean up");
        let _ = std::fs::remove_file(&marker);
    }

    #[cfg(unix)]
    #[test]
    fn a_brain_that_exits_at_once_reports_its_output() {
        let addr = free_addr();
        let err = StartedBrain::start(sh("echo oops >&2; exit 3"), addr, START_WAIT)
            .err()
            .unwrap();
        assert!(
            err.starts_with(&format!("the brain exited (exit code 3) before it listened on {addr}.")),
            "{err}"
        );
        assert!(err.contains("\nbrain: oops"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn a_silent_brain_is_stopped_after_the_wait() {
        let t = Instant::now();
        let err = StartedBrain::start(sh("exec sleep 30"), free_addr(), Duration::from_millis(400))
            .err()
            .unwrap();
        assert!(
            err.contains("did not listen") && err.ends_with("It printed nothing."),
            "{err}"
        );
        assert!(t.elapsed() < Duration::from_secs(10));
    }

    #[cfg(unix)]
    fn listener_script(addr: SocketAddr, tail: &str) -> Command {
        sh(&format!(
            "exec python3 -c 'import socket,sys,time; s=socket.socket(); \
             s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); s.bind((\"127.0.0.1\", {})); s.listen(); {tail}'",
            addr.port()
        ))
    }

    #[cfg(unix)]
    #[test]
    fn a_started_brain_is_reported_and_stopped_on_shutdown() {
        let addr = free_addr();
        let mut b =
            StartedBrain::start(listener_script(addr, "time.sleep(60)"), addr, Duration::from_secs(20)).unwrap();
        assert!(b.exited().is_none());
        drop(b);
        assert!(!listening(addr));
    }

    #[cfg(unix)]
    #[test]
    fn a_process_the_brain_left_behind_does_not_hold_up_quitting() {
        // It inherits the brain's output, so those pipes stay open.
        let addr = free_addr();
        let pidfile = std::env::temp_dir().join(format!("ff-app-leftover-{}-{}", std::process::id(), addr.port()));
        let script = format!(
            "sleep 60 & echo $! > {}; exec python3 -c 'import socket, time; s = socket.socket(); \
             s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); s.bind((\"127.0.0.1\", {})); \
             s.listen(); time.sleep(60)'",
            pidfile.display(),
            addr.port()
        );
        let mut b = StartedBrain::start(sh(&script), addr, Duration::from_secs(20)).unwrap();
        let start = Instant::now();
        let why = b.stop_within(Duration::from_secs(2));
        let took = start.elapsed();
        if let Ok(pid) = std::fs::read_to_string(&pidfile) {
            let _ = Command::new("kill").args(["-9", pid.trim()]).status();
        }
        let _ = std::fs::remove_file(&pidfile);
        assert!(took < Duration::from_secs(10), "{took:?}");
        assert!(why.unwrap().contains("output was still open"));
    }

    #[cfg(unix)]
    #[test]
    fn a_brain_that_dies_while_the_app_runs_is_reported() {
        let addr = free_addr();
        let mut b = StartedBrain::start(
            listener_script(
                addr,
                "time.sleep(1); print(\"error: boom\", file=sys.stderr); sys.exit(4)",
            ),
            addr,
            Duration::from_secs(20),
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        let why = loop {
            if let Some(w) = b.exited() {
                break w;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(100));
        };
        assert_eq!(
            why,
            "the brain exited (exit code 4) while the app ran. Its output:\nbrain: error: boom"
        );
    }
}
