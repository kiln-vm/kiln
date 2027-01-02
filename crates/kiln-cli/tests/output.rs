//! What `kiln` does when its output cannot be written.

use std::fs::OpenOptions;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Command, Output, Stdio};

/// Runs `kiln plugin list`, which prints without needing kilnd.
fn list_plugins(stdout: impl Into<Stdio>) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(["plugin", "list", "--plugins-dir"])
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins"))
        .stdout(stdout)
        .output()
        .unwrap()
}

#[test]
fn ends_quietly_when_the_reader_is_gone() {
    let (reader, writer) = UnixStream::pair().unwrap();
    drop(reader);
    let out = list_plugins(OwnedFd::from(writer));
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    assert_eq!(out.status.code(), Some(141));
}

#[test]
fn says_why_when_the_output_cannot_be_written() {
    let full = OpenOptions::new().write(true).open("/dev/full").unwrap();
    let out = list_plugins(full);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.starts_with("kiln: writing the output: "), "{err}");
    assert_eq!(err.lines().count(), 1, "{err}");
    assert_eq!(out.status.code(), Some(1));
}
