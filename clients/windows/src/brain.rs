//! The bundled brain (public #1213).
//!
//! The MSI puts the client in `bin\` (on PATH) and the brain's Python one
//! folder up, in `brain\python\`. A client started by hand connected to a
//! brain nobody had started and stopped at "connection refused". Now, when
//! nothing listens at `--brain` and the bundled brain is there, the client
//! starts it, waits until it listens, and stops it when the run ends, as the
//! Linux AppImage's AppRun does. If the brain exits first, or never listens,
//! the error carries the brain's own output.
//!
//! OS-neutral: the tests stand a shell script in for the brain's Python.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use freefall_client_core::owner::{self, Listener, Place};

/// How long a brain may take to listen. Its first start can be slow while
/// Windows scans the files; the Start menu entry waits as long.
pub const START_WAIT: Duration = Duration::from_secs(60);
/// The most brain output lines kept for an error (the last ones).
const KEEP_LINES: usize = 200;
/// How long stopping the brain may take: the kill, the wait for it to exit,
/// and the readers that collect what it printed.
pub const STOP_WAIT: Duration = Duration::from_secs(5);
/// Of that, how long the brain gets to stop by itself.
const CLEAN_STOP_WAIT: Duration = Duration::from_secs(2);

/// The bundled brain's Python for the client at `exe`:
/// `<install>\bin\freefall-windows.exe` -> `<install>\brain\python\python.exe`.
/// None outside an install (a cargo build, a copied binary).
pub fn bundled_python(exe: &Path) -> Option<PathBuf> {
    let python = exe.parent()?.parent()?.join("brain").join("python").join("python.exe");
    python.is_file().then_some(python)
}

/// The brain command `freefall-brain` (bin\freefall-brain.exe) runs, on `addr`.
/// It reads the owner token it proves to this client from its stdin.
pub fn command(python: &Path, addr: SocketAddr) -> Command {
    let mut cmd = Command::new(python);
    // -I: isolated, so user site-packages, PYTHONPATH and PYTHONUSERBASE
    // cannot load code into the brain (as freefall-brain).
    // -X utf8: what it prints is read as UTF-8, whatever the code page.
    cmd.args(["-I", "-B", "-X", "utf8", "-m", "freefall.cli", "serve", "--host"])
        .arg(addr.ip().to_string())
        .arg("--port")
        .arg(addr.port().to_string())
        // The brain keeps the shell's keys (the planner's key lives there),
        // but uses a hosted safety checker or speech-to-text only when the
        // user named one (config file, FREEFALL_DECIDER / _STT): a key
        // in the environment alone never sends anything to its company.
        .arg("--only-named-hosted")
        // The brain exits when its stdin closes: when this client exits,
        // even if it crashes, so no brain outlives the run.
        .env("FREEFALL_EXIT_WITH_APP", "1")
        // A brain given an owner token serves only the app holding it. It
        // comes on stdin (`StartedBrain::start_with_token`): other programs
        // of the user can read a process's arguments and environment.
        .arg("--owner-token-stdin")
        .env_remove(owner::TOKEN_ENV);
    cmd
}

/// Whether something accepts connections at `addr`.
pub fn listening(addr: SocketAddr) -> bool {
    TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok()
}

/// A brain this client started. Dropping it stops the brain.
pub struct StartedBrain {
    child: Child,
    output: Arc<Mutex<Vec<String>>>,
    readers: Vec<JoinHandle<()>>,
}

impl StartedBrain {
    /// Start `cmd` and wait up to `wait` for it to listen at `addr`. The
    /// error says why it did not, with what the brain printed.
    pub fn start(cmd: Command, addr: SocketAddr, wait: Duration) -> Result<Self, String> {
        Self::start_with_token(cmd, addr, wait, None)
    }

    /// [`StartedBrain::start`], with the owner token for a brain that reads
    /// it from its stdin.
    pub fn start_with_token(
        mut cmd: Command,
        addr: SocketAddr,
        wait: Duration,
        token: Option<&str>,
    ) -> Result<Self, String> {
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                format!(
                    "cannot start the bundled brain ({}): {e}",
                    cmd.get_program().to_string_lossy()
                )
            })?;
        let output = Arc::new(Mutex::new(Vec::new()));
        let mut readers = Vec::new();
        if let Some(out) = child.stdout.take() {
            readers.push(read_lines(out, output.clone()));
        }
        if let Some(err) = child.stderr.take() {
            readers.push(read_lines(err, output.clone()));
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
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// The brain's notes so far (missing keys, the checker it fell back to).
    pub fn notes(&self) -> Vec<String> {
        let lines = self.output.lock().unwrap_or_else(|e| e.into_inner());
        lines.iter().filter(|l| l.starts_with("note:")).cloned().collect()
    }

    /// The last `n` lines the brain printed (the tray's "Show brain log").
    pub fn recent(&self, n: usize) -> Vec<String> {
        let lines = self.output.lock().unwrap_or_else(|e| e.into_inner());
        lines[lines.len().saturating_sub(n)..].to_vec()
    }

    /// When the brain has exited during the run: why, with its output.
    pub fn exited(&mut self) -> Option<String> {
        let status = self.child.try_wait().ok().flatten()?;
        self.stop();
        Some(format!(
            "the brain exited ({}) during the run.{}",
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

    /// What the brain printed, one `brain:` line each, for an error.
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

fn read_lines(stream: impl Read + Send + 'static, output: Arc<Mutex<Vec<String>>>) -> JoinHandle<()> {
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

/// The brain a real run talks to.
pub struct Ensured {
    /// The brain this run started; dropping it stops the brain.
    pub started: Option<StartedBrain>,
    /// Where to connect: the asked URL, or the next free port when another
    /// program holds the asked one.
    pub url: String,
    /// The token the brain must prove (None: a brain this run did not start).
    pub owner_token: Option<String>,
}

/// How long one probe of the brain port may take.
const PROBE_WAIT: Duration = Duration::from_secs(1);

/// Before a run. A launcher (the Start menu entry) that started a brain for
/// `url` gave its token in the environment: while something listens there,
/// that brain must prove it. Otherwise,
/// in an install, start the bundled brain with a fresh owner token when
/// nothing listens at `url`, or on the next free port when another program
/// (not a Freefall brain) holds it. A Freefall brain someone else runs is
/// used as it is, unverified. Outside an install nothing is started.
pub fn ensure(url: &str, exe: &Path, wait: Duration) -> Result<Ensured, String> {
    ensure_with(url, exe, wait, owner::from_env(url))
}

/// [`owner::place`] for every address `url` names. `localhost` is two of
/// them: when nothing answers at the first, a brain someone else runs on the
/// second is used. Only the same port counts, and only no answer looks further.
fn place_for_url(addrs: &[SocketAddr], probe: &dyn Fn(SocketAddr) -> Listener) -> Result<Place, String> {
    let (&first, rest) = addrs.split_first().ok_or("bad brain address")?;
    let place = owner::place(first, probe)?;
    if matches!(place, Place::Start { moved: None, .. })
        && let Some(&other) = rest.iter().find(|&&a| a != first)
        && probe(other) == Listener::Freefall
    {
        return Ok(Place::Use(other));
    }
    Ok(place)
}

/// [`ensure`] with the launcher's token for `url` (None: no launcher).
pub fn ensure_with(url: &str, exe: &Path, wait: Duration, launcher: Option<String>) -> Result<Ensured, String> {
    let unverified = || Ensured {
        started: None,
        url: url.to_string(),
        owner_token: None,
    };
    let addrs = freefall_client_core::transport::loopback_addrs(url)?;
    // The launcher's brain, while it still listens. If it has gone (its
    // window was closed), start our own below with a fresh token, as when no
    // launcher was involved.
    if let Some(token) = launcher
        && listening(addrs[0])
    {
        return Ok(Ensured {
            owner_token: Some(token),
            ..unverified()
        });
    }
    let Some(python) = bundled_python(exe) else {
        return Ok(unverified());
    };
    match place_for_url(&addrs, &|a| owner::listener(a, PROBE_WAIT))? {
        Place::Use(addr) if addr == addrs[0] => Ok(unverified()),
        Place::Use(addr) => Ok(Ensured {
            url: owner::url(addr),
            ..unverified()
        }),
        Place::Start { addr, moved } => {
            if let Some(note) = moved {
                eprintln!("{note}");
            }
            eprintln!("Starting the bundled brain on {addr}. It stops when this run ends.");
            let token = owner::random_hex()?;
            let started = StartedBrain::start_with_token(command(&python, addr), addr, wait, Some(&token))?;
            Ok(Ensured {
                started: Some(started),
                url: owner::url(addr),
                owner_token: Some(token),
            })
        }
    }
}

/// The hint added to "cannot reach the brain" when this client did not
/// start one (no bundled brain next to it, or a brain that stopped).
pub const START_HINT: &str = "Start the brain first: run freefall-brain in another terminal and leave it open, \
     or start Freefall from the Start menu. If you pass --brain with another port, give the brain the same port \
     (freefall-brain --port N).";

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn free_addr() -> SocketAddr {
        TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap()
    }

    #[test]
    fn a_brain_on_the_second_address_of_a_name_is_used() {
        let v4 = SocketAddr::from(([127, 0, 0, 1], 8765));
        let v6 = SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, 8765));
        let asked = std::cell::RefCell::new(Vec::new());
        let find = |addrs: &[SocketAddr], at: Option<(SocketAddr, Listener)>| {
            asked.borrow_mut().clear();
            place_for_url(addrs, &|a| {
                asked.borrow_mut().push(a);
                at.filter(|(b, _)| *b == a).map_or(Listener::Nothing, |(_, l)| l)
            })
            .unwrap()
        };
        let start = Place::Start { addr: v4, moved: None };
        assert_eq!(find(&[v4, v4, v6], Some((v6, Listener::Freefall))), Place::Use(v6));
        assert_eq!(*asked.borrow(), [v4, v6]);
        // One another app started would refuse us, another program is no brain.
        assert_eq!(find(&[v4, v6], Some((v6, Listener::OwnerOnly))), start);
        assert_eq!(find(&[v4, v6], Some((v6, Listener::Other))), start);
        assert_eq!(find(&[v4], None), start);
        // An answer at the first address ends the search there.
        assert!(matches!(
            find(&[v4, v6], Some((v4, Listener::Other))),
            Place::Start { addr, moved: Some(_) } if addr.is_ipv4() && addr.port() == 8766
        ));
        assert!(!asked.borrow().contains(&v6));
    }

    #[test]
    fn the_bundled_python_is_one_folder_above_bin() {
        let root = std::env::temp_dir().join(format!("freefall-brain-layout-{}", std::process::id()));
        let python = root.join("brain").join("python");
        std::fs::create_dir_all(&python).unwrap();
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let exe = root.join("bin").join("freefall-windows.exe");
        assert_eq!(bundled_python(&exe), None, "no python.exe yet");
        std::fs::write(python.join("python.exe"), b"").unwrap();
        assert_eq!(bundled_python(&exe), Some(python.join("python.exe")));
        assert_eq!(bundled_python(Path::new("freefall-windows.exe")), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_command_is_freefall_brain_cmd_on_the_clients_port() {
        let addr: SocketAddr = "127.0.0.1:8799".parse().unwrap();
        let cmd = command(Path::new("python.exe"), addr);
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
        let envs: Vec<_> = cmd.get_envs().collect();
        assert!(envs.contains(&("FREEFALL_EXIT_WITH_APP".as_ref(), Some("1".as_ref()))));
        assert!(
            envs.contains(&("FREEFALL_OWNER_TOKEN".as_ref(), None)),
            "never a stale one"
        );
    }

    #[test]
    fn nothing_starts_outside_an_install_or_when_a_brain_listens() {
        let exe = Path::new("freefall-windows.exe");
        let addr = free_addr();
        assert!(
            ensure(&format!("ws://{addr}/v1/session"), exe, START_WAIT)
                .unwrap()
                .started
                .is_none()
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/v1/session", listener.local_addr().unwrap());
        let ensured = ensure(&url, exe, START_WAIT).unwrap();
        assert!(ensured.started.is_none() && ensured.owner_token.is_none());
        assert_eq!(ensured.url, url);
        assert!(ensure("ws://example.com:8765/v1/session", exe, START_WAIT).is_err());
    }

    #[test]
    fn a_launcher_token_is_used_only_while_its_brain_listens() {
        let exe = Path::new("freefall-windows.exe");
        let token = Some("a".repeat(64));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/v1/session", listener.local_addr().unwrap());
        let ensured = ensure_with(&url, exe, START_WAIT, token.clone()).unwrap();
        assert_eq!(ensured.owner_token, token, "the launcher's brain proves its token");
        // The launcher's brain has gone: the token is not offered to whatever
        // comes next; the run goes on as if no launcher were involved (here
        // outside an install, so nothing starts and nothing is verified).
        // (Port 1: nothing listens there, and no other test can take it.)
        let gone = "ws://127.0.0.1:1/v1/session";
        let ensured = ensure_with(gone, exe, START_WAIT, token).unwrap();
        assert!(ensured.started.is_none() && ensured.owner_token.is_none());
    }

    #[test]
    fn a_missing_brain_program_says_so() {
        let err = StartedBrain::start(Command::new("freefall-no-such-python"), free_addr(), START_WAIT)
            .err()
            .unwrap();
        assert!(
            err.starts_with("cannot start the bundled brain (freefall-no-such-python):"),
            "{err}"
        );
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
        read_lines(Broken(b"note: ready\nerror: no mem"), output.clone())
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
        let marker = std::env::temp_dir().join(format!("freefall-clean-win-{}-{}", std::process::id(), addr.port()));
        let script = format!(
            "exec python3 -c 'import socket, sys; print(\"note: token\", sys.stdin.readline().strip(), flush=True); \
             s = socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); \
             s.bind((\"127.0.0.1\", {})); s.listen(); sys.stdin.read(); open(\"{}\", \"w\").close()'",
            addr.port(),
            marker.display()
        );
        let token = "a".repeat(64);
        let mut brain =
            StartedBrain::start_with_token(sh(&script), addr, Duration::from_secs(20), Some(&token)).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(brain.exited(), None, "stdin closed while the run was on");
        assert!(brain.printed().contains(&format!("note: token {token}")));
        drop(brain);
        assert!(marker.is_file(), "the brain was killed before it could clean up");
        let _ = std::fs::remove_file(&marker);
    }

    #[cfg(unix)]
    #[test]
    fn a_brain_that_exits_at_once_reports_its_own_output() {
        let cmd = sh("echo 'brain python: test'; echo 'ModuleNotFoundError: No module named freefall' >&2; exit 3");
        let addr = free_addr();
        let err = StartedBrain::start(cmd, addr, START_WAIT).err().unwrap();
        assert!(
            err.starts_with(&format!("the brain exited (exit code 3) before it listened on {addr}.")),
            "{err}"
        );
        assert!(
            err.contains("\nbrain: ModuleNotFoundError: No module named freefall"),
            "{err}"
        );
        assert!(err.contains("\nbrain: brain python: test"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn a_silent_brain_that_never_listens_is_stopped() {
        let start = Instant::now();
        let err = StartedBrain::start(sh("exec sleep 30"), free_addr(), Duration::from_millis(500))
            .err()
            .unwrap();
        assert!(err.contains("did not listen"), "{err}");
        assert!(err.ends_with("It printed nothing."), "{err}");
        assert!(start.elapsed() < Duration::from_secs(10), "stopped, not waited out");
    }

    #[cfg(unix)]
    #[test]
    fn a_listening_brain_is_used_and_stopped_on_drop() {
        // A stand-in brain that prints a note and then listens until killed.
        let addr = free_addr();
        let script = format!(
            "echo 'note: model x needs KEY, which is not set'; \
             exec python3 -c 'import socket, time; s = socket.socket(); \
             s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); s.bind((\"127.0.0.1\", {})); s.listen(); time.sleep(60)'",
            addr.port()
        );
        let mut brain = StartedBrain::start(sh(&script), addr, Duration::from_secs(20)).unwrap();
        assert_eq!(brain.notes(), ["note: model x needs KEY, which is not set"]);
        assert!(brain.exited().is_none(), "still running");
        drop(brain);
        assert!(!listening(addr), "the brain stopped with the run");
    }

    /// A stand-in brain that listens and leaves a child holding its output
    /// open, the way a checker subprocess it started does.
    #[cfg(unix)]
    fn with_a_leftover_child(addr: SocketAddr) -> (Command, PathBuf) {
        let pidfile = std::env::temp_dir().join(format!("freefall-leftover-{}-{}", std::process::id(), addr.port()));
        let script = format!(
            "sleep 60 & echo $! > {}; exec python3 -c 'import socket, time; s = socket.socket(); \
             s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); s.bind((\"127.0.0.1\", {})); \
             s.listen(); time.sleep(60)'",
            pidfile.display(),
            addr.port()
        );
        (sh(&script), pidfile)
    }

    #[cfg(unix)]
    fn kill_leftover(pidfile: &Path) {
        let pid = std::fs::read_to_string(pidfile).unwrap_or_default().trim().to_string();
        if !pid.is_empty() {
            let _ = std::process::Command::new("kill").args(["-9", &pid]).status();
        }
        let _ = std::fs::remove_file(pidfile);
    }

    #[cfg(unix)]
    #[test]
    fn dropping_the_brain_does_not_wait_for_a_process_it_left_behind() {
        // The brain's own child inherits its stdout and stderr, so those
        // pipes stay open after the brain is killed. A client that waits for
        // the pipes to close never finishes quitting.
        let addr = free_addr();
        let (cmd, pidfile) = with_a_leftover_child(addr);
        let brain = StartedBrain::start(cmd, addr, Duration::from_secs(20)).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            drop(brain);
            let _ = tx.send(());
        });
        let dropped = rx.recv_timeout(Duration::from_secs(10));
        kill_leftover(&pidfile);
        assert!(
            dropped.is_ok(),
            "dropping the brain never returned: a process it started held its output open"
        );
    }

    #[cfg(unix)]
    #[test]
    fn stopping_says_when_a_process_the_brain_started_still_holds_its_output() {
        let addr = free_addr();
        let (cmd, pidfile) = with_a_leftover_child(addr);
        let mut brain = StartedBrain::start(cmd, addr, Duration::from_secs(20)).unwrap();
        let why = brain.stop_within(Duration::from_secs(2));
        kill_leftover(&pidfile);
        let why = why.expect("a process still held the brain's output open, so stopping had something to say");
        assert!(why.contains("output was still open 2 s after it stopped"), "{why}");
        // Safe to repeat: nothing left to wait for.
        assert_eq!(brain.stop_within(Duration::from_secs(2)), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_brain_that_dies_during_the_run_says_why() {
        let addr = free_addr();
        let script = format!(
            "exec python3 -c 'import socket, sys, time; s = socket.socket(); \
             s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); s.bind((\"127.0.0.1\", {})); s.listen(); \
             time.sleep(1); print(\"error: boom\", file=sys.stderr); sys.exit(4)'",
            addr.port()
        );
        let mut brain = StartedBrain::start(sh(&script), addr, Duration::from_secs(20)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        let why = loop {
            if let Some(why) = brain.exited() {
                break why;
            }
            assert!(Instant::now() < deadline, "the stand-in brain should exit");
            std::thread::sleep(Duration::from_millis(100));
        };
        assert_eq!(
            why,
            "the brain exited (exit code 4) during the run. Its output:\nbrain: error: boom"
        );
    }
}
