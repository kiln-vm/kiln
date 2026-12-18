//! Shared by the tests that start real QEMU processes.

use std::path::Path;

use nix::sys::signal::{Signal, kill};
use nix::unistd::{Pid, getpid};

/// A temporary directory for one test. QEMU and swtpm run in their own
/// sessions so that they outlive kilnd; when a test fails half-way, nothing
/// stops them. Dropping this kills every process of ours whose command line
/// names a path inside the directory (every QEMU and helper the test
/// started does: their sockets live there), then removes the directory.
pub struct TestDir(tempfile::TempDir);

impl TestDir {
    pub fn path(&self) -> &Path {
        self.0.path()
    }
}

pub fn test_dir() -> TestDir {
    TestDir(tempfile::tempdir().unwrap())
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let needle = self.path().as_os_str().as_encoded_bytes().to_vec();
        let me = getpid().as_raw();
        let Ok(procs) = std::fs::read_dir("/proc") else {
            return;
        };
        for entry in procs.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.parse::<i32>().ok())
            else {
                continue;
            };
            if pid == me {
                continue;
            }
            let Ok(cmdline) = std::fs::read(entry.path().join("cmdline")) else {
                continue;
            };
            if cmdline.windows(needle.len()).any(|w| w == needle) {
                // Fails harmlessly for processes of other users and for
                // ones that already exited.
                let _ = kill(Pid::from_raw(pid), Signal::SIGKILL);
            }
        }
    }
}
