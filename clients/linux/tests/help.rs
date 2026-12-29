use std::process::Command;

#[test]
fn help_explains_the_simulated_desktop_without_contacting_a_brain() {
    for flag in ["-h", "--help"] {
        let out = Command::new(env!("CARGO_BIN_EXE_freefall-linux"))
            .arg(flag)
            .output()
            .unwrap();
        assert!(out.status.success());
        assert!(out.stderr.is_empty());
        let help = String::from_utf8(out.stdout).unwrap();
        assert!(help.contains("[--fake]"));
        assert!(help.contains("simulated desktop"));
        assert!(help.contains("model"));
        assert!(help.contains("--max-width"));
    }
    let bad = Command::new(env!("CARGO_BIN_EXE_freefall-linux"))
        .arg("--unknown")
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(2));
    assert!(String::from_utf8(bad.stderr).unwrap().contains("unknown argument"));
}

#[test]
fn version_prints_the_name_and_the_whole_version() {
    let out = Command::new(env!("CARGO_BIN_EXE_freefall-linux"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(out.status.success() && out.stderr.is_empty());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().trim_end(),
        concat!("freefall-linux ", env!("CARGO_PKG_VERSION"))
    );
}

#[cfg(unix)]
#[test]
fn an_argument_that_is_no_text_is_refused_without_a_panic() {
    use std::os::unix::ffi::OsStrExt;
    let out = Command::new(env!("CARGO_BIN_EXE_freefall-linux"))
        .arg(std::ffi::OsStr::from_bytes(b"--text\xff"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        String::from_utf8(out.stderr).unwrap().trim_end(),
        "error: command-line arguments must be valid Unicode"
    );
}
