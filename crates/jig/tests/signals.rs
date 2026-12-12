//! Signals: Ctrl-C (SIGINT to the foreground process group) and SIGTERM to
//! jig alone (DESIGN.md 1.8, 2; `StepStatus::exit_code`).
#![cfg(unix)]

#[macro_use]
mod common;

use common::{Project, wait_with_timeout};
use std::os::unix::process::CommandExt;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

/// Kills the process group on drop, so a failing test leaves nothing behind.
struct GroupGuard {
    child: Child,
}

impl GroupGuard {
    fn pgid(&self) -> u32 {
        self.child.id()
    }
}

impl Drop for GroupGuard {
    fn drop(&mut self) {
        kill(&format!("-{}", self.pgid()), "KILL");
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `kill -<signal> -- <target>` via the `kill` program.
fn kill(target: &str, signal: &str) -> bool {
    std::process::Command::new("kill")
        .args([&format!("-{signal}"), "--", target])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Is any process left in the group?
fn group_alive(pgid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", "--", &format!("-{pgid}")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Start `jig <args>` in its own process group and wait until `marker`
/// exists (the script has started).
fn start(p: &Project, args: &[&str], marker: &str) -> GroupGuard {
    let mut cmd = p.jig().args(args).command();
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).process_group(0);
    let guard = GroupGuard { child: cmd.spawn().expect("spawn jig") };
    let deadline = Instant::now() + Duration::from_secs(30);
    while !p.exists(marker) {
        assert!(Instant::now() < deadline, "script never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    // Let the shell reach its `sleep`.
    std::thread::sleep(Duration::from_millis(200));
    guard
}

fn wait_gone(pgid: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !group_alive(pgid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

const SLEEPER: &str = "s:\n    touch started\n    sleep 30\n    touch finished\n\
sb:\n    #!/bin/sh\n    echo \"$0\" > script-path\n    touch started\n    sleep 30\n    touch finished\n";

#[test]
fn sigint_to_group_exits_130() {
    require!("kill", "sleep", "touch");
    let p = Project::new(SLEEPER);
    let mut guard = start(&p, &["s"], "started");
    assert!(kill(&format!("-{}", guard.pgid()), "INT"));
    let status = wait_with_timeout(&mut guard.child, Duration::from_secs(20)).expect("jig did not exit");
    assert_eq!(status.code(), Some(130), "{status:?}");
    assert!(wait_gone(guard.pgid(), Duration::from_secs(5)), "processes left in the group");
    assert!(!p.exists("finished"));
}

#[test]
fn sigint_removes_shebang_temp_file() {
    require!("kill", "sleep", "touch");
    let p = Project::new(SLEEPER);
    let mut guard = start(&p, &["sb"], "started");
    let script = p.read("script-path").trim().to_string();
    assert!(std::path::Path::new(&script).exists(), "temp script {script} should exist while running");
    assert!(kill(&format!("-{}", guard.pgid()), "INT"));
    let status = wait_with_timeout(&mut guard.child, Duration::from_secs(20)).expect("jig did not exit");
    assert_eq!(status.code(), Some(130), "{status:?}");
    assert!(!std::path::Path::new(&script).exists(), "temp script {script} left behind");
    assert!(p.tmp_entries().is_empty(), "{:?}", p.tmp_entries());
}

#[test]
fn sigterm_to_jig_stops_it() {
    require!("kill", "sleep", "touch");
    let p = Project::new(SLEEPER);
    let mut guard = start(&p, &["s"], "started");
    let started = Instant::now();
    assert!(kill(&guard.pgid().to_string(), "TERM"));
    let status = wait_with_timeout(&mut guard.child, Duration::from_secs(20)).expect("jig did not exit");
    assert!(started.elapsed() < Duration::from_secs(10), "took {:?}", started.elapsed());
    assert!(!status.success(), "{status:?}");
    assert!(!p.exists("finished"));
}

#[test]
fn sigterm_to_jig_stops_the_whole_script() {
    require!("kill", "sleep", "touch");
    let p = Project::new(SLEEPER);
    let mut guard = start(&p, &["s"], "started");
    assert!(kill(&guard.pgid().to_string(), "TERM"));
    wait_with_timeout(&mut guard.child, Duration::from_secs(20)).expect("jig did not exit");
    assert!(wait_gone(guard.pgid(), Duration::from_secs(5)), "the script's `sleep` outlived jig");
}

#[test]
fn sigterm_removes_shebang_temp_file() {
    require!("kill", "sleep", "touch");
    let p = Project::new(SLEEPER);
    let mut guard = start(&p, &["sb"], "started");
    let script = p.read("script-path").trim().to_string();
    assert!(kill(&guard.pgid().to_string(), "TERM"));
    wait_with_timeout(&mut guard.child, Duration::from_secs(20)).expect("jig did not exit");
    assert!(!std::path::Path::new(&script).exists(), "temp script {script} left behind");
}

#[test]
fn sigterm_exit_code_is_143() {
    require!("kill", "sleep", "touch");
    let p = Project::new(SLEEPER);
    let mut guard = start(&p, &["s"], "started");
    assert!(kill(&guard.pgid().to_string(), "TERM"));
    let status = wait_with_timeout(&mut guard.child, Duration::from_secs(20)).expect("jig did not exit");
    assert_eq!(status.code(), Some(143));
}

#[test]
fn script_that_ignores_sigint_is_not_killed_by_jig() {
    // With inherited stdio the script owns Ctrl-C; jig waits for it.
    require!("kill", "sleep", "touch");
    let p = Project::new(
        "r:\n    trap 'echo trapped > trapped' INT\n    touch started\n    sleep 2 & wait\n    touch finished\n",
    );
    let mut guard = start(&p, &["r"], "started");
    kill(&format!("-{}", guard.pgid()), "INT");
    let status = wait_with_timeout(&mut guard.child, Duration::from_secs(20));
    assert!(status.is_some(), "jig hung");
}
