//! What the client says before it reaches for a brain or the screen.

use std::process::Command;

#[test]
fn version_prints_the_name_and_the_whole_version() {
    let out = Command::new(env!("CARGO_BIN_EXE_freefall-windows"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(out.status.success() && out.stderr.is_empty());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().trim_end(),
        concat!("freefall-windows ", env!("CARGO_PKG_VERSION"))
    );
}

/// No brain is reached or started for an app that is not there.
#[cfg(windows)]
#[test]
fn a_missing_private_app_is_said_before_the_brain_is_reached() {
    let brain = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    brain.set_nonblocking(true).unwrap();
    let url = format!("ws://{}/v1/session", brain.local_addr().unwrap());
    let out = Command::new(env!("CARGO_BIN_EXE_freefall-windows"))
        .args(["--brain", &url, "--text", "hi", "--private", "freefall-no-such-app"])
        .output()
        .unwrap();
    let error = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(1), "{error}");
    assert!(error.contains("freefall-no-such-app"), "{error}");
    assert!(brain.accept().is_err(), "the brain was reached: {error}");
}
