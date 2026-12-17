//! "Use my ChatGPT plan": the brain plans through the Codex CLI the user
//! installed and signed in with (`codex login`). Ported from
//! `ChatGPTPlan.swift`. Freefall never installs Codex and never opens its
//! credential files: it only runs `codex login status`, and keeps one category
//! of the answer (with an API key sign-in the text holds a masked key).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SignIn {
    Missing,
    Chatgpt,
    ApiKey,
    SignedOut,
    Unknown,
}

impl SignIn {
    /// The option can be turned on only with a ChatGPT sign-in.
    pub fn usable(self) -> bool {
        self == SignIn::Chatgpt
    }
}

/// `codex login status` -> a category. The text itself is dropped.
pub fn classify(exit_ok: bool, output: &str) -> SignIn {
    let t = output.to_lowercase();
    if !exit_ok || t.contains("not logged in") {
        SignIn::SignedOut
    } else if t.contains("chatgpt") {
        SignIn::Chatgpt
    } else if t.contains("api key") {
        SignIn::ApiKey
    } else {
        SignIn::Unknown
    }
}

/// The usual install folders, searched before PATH so an earlier PATH folder
/// cannot shadow a normal install.
pub fn candidate_dirs(home: &str) -> Vec<PathBuf> {
    [".local/bin", ".npm-global/bin", ".bun/bin", ".volta/bin", ".cargo/bin"]
        .iter()
        .map(|d| Path::new(home).join(d))
        .chain(
            ["/usr/local/bin", "/usr/bin", "/opt/homebrew/bin"]
                .iter()
                .map(PathBuf::from),
        )
        .collect()
}

/// An absolute executable file that only root or this user can replace, in a
/// folder only they can write to (Unix). Where this cannot be checked (Windows)
/// the file must exist and be a file.
#[cfg(unix)]
pub fn trusted(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY-free uid: read it from /proc/self (no libc call).
    let me = std::fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(u32::MAX);
    let safe = |m: &std::fs::Metadata| {
        (m.uid() == 0 || m.uid() == me) && m.mode() & 0o002 == 0 && (m.mode() & 0o020 == 0 || m.gid() == 0)
    };
    let Ok(real) = std::fs::canonicalize(path) else {
        return false;
    };
    let Some(dir) = path.parent() else { return false };
    let Some(real_dir) = real.parent() else { return false };
    let Ok(file) = std::fs::metadata(&real) else {
        return false;
    };
    file.is_file()
        && file.mode() & 0o111 != 0
        && [dir, real_dir, real.as_path()]
            .iter()
            .all(|p| std::fs::metadata(p).map(|m| safe(&m)).unwrap_or(false))
}

#[cfg(not(unix))]
pub fn trusted(path: &Path) -> bool {
    path.is_absolute() && path.is_file()
}

/// `codex` in the candidate folders, then absolute PATH folders.
pub fn find_codex(home: &str, path_var: Option<&str>) -> Option<PathBuf> {
    let exe = if cfg!(windows) { "codex.cmd" } else { "codex" };
    let from_path = path_var
        .into_iter()
        .flat_map(std::env::split_paths)
        .filter(|d| d.is_absolute() && d != Path::new("."));
    candidate_dirs(home)
        .into_iter()
        .chain(from_path)
        .map(|d| d.join(exe))
        .find(|p| trusted(p))
}

/// Run `codex login status` with no keys and a small environment.
pub fn status(codex: &Path, timeout: Duration) -> SignIn {
    let mut cmd = Command::new(codex);
    cmd.args(["login", "status"])
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for k in [
        "HOME",
        "USER",
        "LOGNAME",
        "LANG",
        "CODEX_HOME",
        "HTTPS_PROXY",
        "HTTP_PROXY",
        "NO_PROXY",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "USERPROFILE",
        "APPDATA",
        "SYSTEMROOT",
    ] {
        if let Ok(v) = std::env::var(k) {
            cmd.env(k, v);
        }
    }
    if let Some(dir) = codex.parent() {
        cmd.env("PATH", child_path(dir, std::env::var_os("PATH").as_deref()));
    }
    let Ok(mut child) = cmd.spawn() else {
        return SignIn::Unknown;
    };
    let end = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                let mut text = String::new();
                for s in [
                    child.stdout.take().map(|x| Box::new(x) as Box<dyn std::io::Read>),
                    child.stderr.take().map(|x| Box::new(x) as Box<dyn std::io::Read>),
                ]
                .into_iter()
                .flatten()
                {
                    let mut s = s;
                    let mut b = String::new();
                    let _ = std::io::Read::take(&mut s, 64 * 1024).read_to_string(&mut b);
                    text.push_str(&b);
                }
                return classify(st.success(), &text);
            }
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return SignIn::Unknown;
            }
        }
    }
}

/// PATH for `codex login status`: Codex's folder first. On Windows the
/// inherited PATH follows (`;`-separated), because npm's `codex.cmd` runs
/// `node` found through PATH; elsewhere only the system folders.
#[cfg(windows)]
fn child_path(dir: &Path, inherited: Option<&std::ffi::OsStr>) -> std::ffi::OsString {
    let rest = inherited.map(std::env::split_paths).into_iter().flatten();
    std::env::join_paths(std::iter::once(dir.to_path_buf()).chain(rest))
        .unwrap_or_else(|_| dir.as_os_str().to_os_string())
}

#[cfg(not(windows))]
fn child_path(dir: &Path, _inherited: Option<&std::ffi::OsStr>) -> std::ffi::OsString {
    format!("{}:/usr/bin:/bin", dir.display()).into()
}

/// Everything in one call.
pub fn check(home: &str, path_var: Option<&str>) -> SignIn {
    match find_codex(home, path_var) {
        Some(p) => status(&p, Duration::from_secs(10)),
        None => SignIn::Missing,
    }
}

use std::io::Read as _;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_status_text_becomes_one_category() {
        assert_eq!(classify(true, "Logged in using ChatGPT"), SignIn::Chatgpt);
        assert_eq!(classify(true, "Logged in using an API key - sk-***abc"), SignIn::ApiKey);
        assert_eq!(classify(false, "anything"), SignIn::SignedOut);
        assert_eq!(classify(true, "Not logged in"), SignIn::SignedOut);
        assert_eq!(classify(true, "hello"), SignIn::Unknown);
        assert!(SignIn::Chatgpt.usable() && !SignIn::ApiKey.usable());
    }

    #[test]
    fn a_missing_codex_is_missing() {
        assert_eq!(check("/nonexistent-home", Some("")), SignIn::Missing);
    }

    #[cfg(unix)]
    #[test]
    fn a_trusted_stub_is_run_and_a_world_writable_one_is_not() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ff-codex-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let codex = dir.join("codex");
        std::fs::write(&codex, "#!/bin/sh\necho 'Logged in using ChatGPT'\n").unwrap();
        std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = dir.to_str().unwrap().to_string();
        assert_eq!(find_codex("/nonexistent-home", Some(&path)), Some(codex.clone()));
        assert_eq!(check("/nonexistent-home", Some(&path)), SignIn::Chatgpt);
        std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o757)).unwrap();
        assert_eq!(find_codex("/nonexistent-home", Some(&path)), None, "world-writable");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn an_npm_codex_cmd_finds_node_through_the_inherited_path() {
        // npm's codex.cmd runs `node` from PATH; with only Codex's folder on PATH
        // it fails and a signed-in user reads as signed out.
        if std::process::Command::new("node").arg("--version").output().is_err() {
            eprintln!("skip: node is not on PATH");
            return;
        }
        let dir = std::env::temp_dir().join(format!("ff-codex-npm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let codex = dir.join("codex.cmd");
        std::fs::write(&codex, "@node -e \"console.log('Logged in using ChatGPT')\"\r\n").unwrap();
        assert_eq!(status(&codex, Duration::from_secs(10)), SignIn::Chatgpt);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn the_windows_child_path_puts_codex_first_then_the_inherited_path() {
        let p = child_path(Path::new(r"C:\npm"), Some(std::ffi::OsStr::new(r"C:\node;C:\Windows")));
        assert_eq!(p, std::ffi::OsString::from(r"C:\npm;C:\node;C:\Windows"));
    }

    #[test]
    fn relative_path_folders_are_never_searched() {
        assert_eq!(find_codex("/nonexistent-home", Some(".:relative/dir")), None);
    }
}
