//! Ctrl-C and Ctrl-\ while a script runs with inherited stdio.
//!
//! Two kinds of test. The first kind never sends a signal to anything but a
//! script's own shell and only looks at dispositions. The second kind sends
//! a real SIGINT or SIGQUIT the way a terminal does, to a whole process
//! group. That group is never the one the tests run in (cargo is in it):
//! this test binary is started again as a helper in a process group of its
//! own, running only [`interrupt_helper`], and that group gets the signal.
//!
//! The SIGTERM tests at the end work the same way: the signal goes to the
//! helper process alone, which then stops its script as jig would.

use super::{serial_inherit, skip_without_sh};
use crate::exec::{Script, StdioMode, run_backtick, run_script};
use crate::interrupt::IgnoreInterrupts;
use jig_model::{CancelToken, StepStatus};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn sh() -> Vec<String> {
    vec!["sh".into(), "-eu".into(), "-c".into()]
}

/// The current handler of a signal: `SIG_DFL`, `SIG_IGN` or a function.
fn disposition(signal: libc::c_int) -> libc::sighandler_t {
    // SAFETY: only reads the current disposition into a valid struct.
    unsafe {
        let mut current: libc::sigaction = std::mem::zeroed();
        libc::sigaction(signal, std::ptr::null(), &mut current);
        current.sa_sigaction
    }
}

fn dispositions() -> (libc::sighandler_t, libc::sighandler_t) {
    (disposition(libc::SIGINT), disposition(libc::SIGQUIT))
}

const IGNORED: (libc::sighandler_t, libc::sighandler_t) = (libc::SIG_IGN, libc::SIG_IGN);

fn inherit(text: &str, cwd: &Path, cancel: &CancelToken) -> StepStatus {
    run_script(
        &Script { text, shell: &sh(), cwd, env: &[], as_file: text.starts_with("#!") },
        StdioMode::Inherit,
        cancel,
        &mut |_, _| {},
    )
}

fn wait_for(path: &Path, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !path.exists() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Run something that starts a script which waits for the file `go`, and
/// report the dispositions of this process while that script is running.
fn dispositions_during(dir: &Path, run: impl FnOnce(&str) + Send) -> (libc::sighandler_t, libc::sighandler_t) {
    let script = "echo > started\nwhile [ ! -e go ]; do sleep 0.02; done\n";
    std::thread::scope(|scope| {
        let runner = scope.spawn(|| run(script));
        wait_for(&dir.join("started"), "the script to start");
        let during = dispositions();
        std::fs::write(dir.join("go"), "").unwrap();
        runner.join().unwrap();
        during
    })
}

// ---- dispositions, without sending signals to anyone else ------------------

#[test]
fn inherit_ignores_interrupts_while_the_script_runs_and_restores_them() {
    if skip_without_sh() {
        return;
    }
    let _serial = serial_inherit();
    let dir = tempfile::tempdir().unwrap();
    let before = dispositions();
    let during = dispositions_during(dir.path(), |script| {
        assert_eq!(inherit(script, dir.path(), &CancelToken::new()), StepStatus::Success);
    });
    assert_eq!(during, IGNORED, "SIGINT and SIGQUIT are ignored while the script runs");
    assert_eq!(dispositions(), before, "and restored afterwards");
    assert_ne!(before, IGNORED, "(the test would prove nothing if they were ignored anyway)");
}

#[test]
fn the_script_does_not_inherit_the_ignored_signals() {
    if skip_without_sh() {
        return;
    }
    let _serial = serial_inherit();
    if disposition(libc::SIGINT) == libc::SIG_IGN {
        eprintln!("SIGINT is ignored in this environment; skipping");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    // The shell interrupts itself (and only itself). Had it been started
    // with SIGINT ignored, nothing would happen and it would go on.
    let status = inherit("kill -INT $$\nsleep 1\necho > survived\n", dir.path(), &CancelToken::new());
    assert_eq!(status, StepStatus::Signaled { signal: libc::SIGINT });
    assert_eq!(status.exit_code(), 130);
    assert!(!dir.path().join("survived").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn the_kernel_agrees_about_who_ignores_what() {
    if skip_without_sh() {
        return;
    }
    let _serial = serial_inherit();
    if dispositions().0 == libc::SIG_IGN || dispositions().1 == libc::SIG_IGN {
        eprintln!("SIGINT or SIGQUIT is ignored in this environment; skipping");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    // `SigIgn` in /proc/<pid>/status is the mask of ignored signals. The
    // child is observed through a command the script runs (`grep` reading
    // its own status) rather than the shell itself: a shell may choose to
    // ignore SIGQUIT for its own purposes, as bash does.
    let script = "grep SigIgn /proc/$PPID/status > parent\ngrep SigIgn /proc/self/status > child\n";
    assert_eq!(inherit(script, dir.path(), &CancelToken::new()), StepStatus::Success);
    let mask = |file: &str| {
        let text = std::fs::read_to_string(dir.path().join(file)).unwrap();
        u64::from_str_radix(text.split_whitespace().nth(1).unwrap(), 16).unwrap()
    };
    let both = (1 << (libc::SIGINT - 1)) | (1 << (libc::SIGQUIT - 1));
    assert_eq!(mask("parent") & both, both, "jig ignores both signals during the run");
    assert_eq!(mask("child") & both, 0, "what the script runs has both at their defaults");
    let own = std::fs::read_to_string("/proc/self/status").unwrap();
    let own = own.lines().find_map(|l| l.strip_prefix("SigIgn:")).unwrap().trim();
    assert_eq!(u64::from_str_radix(own, 16).unwrap() & both, 0, "and jig stops ignoring them afterwards");
}

#[test]
fn a_signal_that_was_already_ignored_stays_ignored() {
    if skip_without_sh() {
        return;
    }
    let _serial = serial_inherit();
    let dir = tempfile::tempdir().unwrap();
    // As for a background job started by a shell without job control.
    // SAFETY: changes (and below restores) this process's SIGQUIT disposition.
    let original = unsafe { libc::signal(libc::SIGQUIT, libc::SIG_IGN) };
    let status = inherit("kill -QUIT $$\necho > survived\n", dir.path(), &CancelToken::new());
    let after = disposition(libc::SIGQUIT);
    // SAFETY: as above.
    unsafe { libc::signal(libc::SIGQUIT, original) };
    assert_eq!(status, StepStatus::Success, "the script keeps the inherited ignore, as with system(3)");
    assert!(dir.path().join("survived").exists());
    assert_eq!(after, libc::SIG_IGN, "what is restored is the previous disposition, not the default");
}

#[test]
fn overlapping_runs_restore_the_dispositions_after_the_last_one() {
    let _serial = serial_inherit();
    let before = dispositions();
    let first = IgnoreInterrupts::begin();
    assert_eq!(dispositions(), IGNORED);
    let second = IgnoreInterrupts::begin();
    let third = IgnoreInterrupts::begin();
    drop(first);
    assert_eq!(dispositions(), IGNORED, "two runs are still going");
    drop(third);
    assert_eq!(dispositions(), IGNORED, "one run is still going");
    drop(second);
    assert_eq!(dispositions(), before);
    // And again, from the top.
    let again = IgnoreInterrupts::begin();
    assert_eq!(dispositions(), IGNORED);
    drop(again);
    assert_eq!(dispositions(), before);
}

#[test]
fn overlapping_scripts_on_two_threads() {
    if skip_without_sh() {
        return;
    }
    let _serial = serial_inherit();
    let dir = tempfile::tempdir().unwrap();
    let before = dispositions();
    // A short script starts and finishes while a longer one is running.
    let during = dispositions_during(dir.path(), |script| {
        assert_eq!(inherit(script, dir.path(), &CancelToken::new()), StepStatus::Success);
        assert_eq!(dispositions(), before);
    });
    assert_eq!(during, IGNORED);
    let inner = tempfile::tempdir().unwrap();
    let while_outer_runs = std::thread::scope(|scope| {
        let outer = scope.spawn(|| {
            inherit("echo > started\nwhile [ ! -e go ]; do sleep 0.02; done\n", inner.path(), &CancelToken::new())
        });
        wait_for(&inner.path().join("started"), "the outer script");
        assert_eq!(inherit("true", inner.path(), &CancelToken::new()), StepStatus::Success);
        let seen = dispositions();
        std::fs::write(inner.path().join("go"), "").unwrap();
        assert_eq!(outer.join().unwrap(), StepStatus::Success);
        seen
    });
    assert_eq!(while_outer_runs, IGNORED, "the inner run ending does not restore anything yet");
    assert_eq!(dispositions(), before);
}

#[test]
fn capture_mode_and_backticks_leave_the_dispositions_alone() {
    if skip_without_sh() {
        return;
    }
    let _serial = serial_inherit();
    let before = dispositions();
    let dir = tempfile::tempdir().unwrap();
    let during = dispositions_during(dir.path(), |script| {
        let script = Script { text: script, shell: &sh(), cwd: dir.path(), env: &[], as_file: false };
        assert_eq!(run_script(&script, StdioMode::Capture, &CancelToken::new(), &mut |_, _| {}), StepStatus::Success);
    });
    assert_eq!(during, before, "capture mode");

    for stdio in [StdioMode::Inherit, StdioMode::Capture] {
        let dir = tempfile::tempdir().unwrap();
        let during = dispositions_during(dir.path(), |script| {
            let script = Script { text: script, shell: &sh(), cwd: dir.path(), env: &[], as_file: false };
            run_backtick(&script, stdio, &CancelToken::new()).unwrap();
        });
        assert_eq!(during, before, "a backtick with {stdio:?}");
    }
    assert_eq!(dispositions(), before);
}

#[test]
fn dispositions_are_restored_on_every_way_out() {
    if skip_without_sh() {
        return;
    }
    let _serial = serial_inherit();
    let before = dispositions();
    let dir = tempfile::tempdir().unwrap();
    let never = CancelToken::new();
    let run = |text: &str, shell: &[String], cwd: &Path, cancel: &CancelToken| {
        let status = run_script(
            &Script { text, shell, cwd, env: &[], as_file: text.starts_with("#!") },
            StdioMode::Inherit,
            cancel,
            &mut |_, _| {},
        );
        assert_eq!(dispositions(), before, "after {status:?}");
        status
    };
    assert_eq!(run("exit 3", &sh(), dir.path(), &never), StepStatus::Failed { code: 3 });
    assert_eq!(run("kill -TERM $$", &sh(), dir.path(), &never), StepStatus::Signaled { signal: libc::SIGTERM });
    // The script cannot be started at all.
    assert!(matches!(run("true", &["jig-test-no-such-shell".into()], dir.path(), &never), StepStatus::Error { .. }));
    assert!(matches!(run("true", &[], dir.path(), &never), StepStatus::Error { .. }));
    assert!(matches!(run("true", &sh(), &dir.path().join("gone"), &never), StepStatus::Error { .. }));
    assert!(matches!(run("#!/jig-test/no/such/interpreter\n", &sh(), dir.path(), &never), StepStatus::Error { .. }));
    // Cancelled before it starts, and while it runs.
    let cancelled = CancelToken::new();
    cancelled.cancel();
    assert_eq!(run("true", &sh(), dir.path(), &cancelled), StepStatus::Cancelled);
    if super::skip_as_group_leader() {
        return;
    }
    let soon = CancelToken::new();
    let handle = soon.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        handle.cancel();
    });
    assert_eq!(run("exec sleep 30", &sh(), dir.path(), &soon), StepStatus::Cancelled);
    canceller.join().unwrap();
}

// ---- real signals, sent to a helper's own process group --------------------

/// Not a test of its own: the body of the helper process (see the module
/// documentation). It plays the part of jig: it runs the script it is given
/// with inherited stdio, then a second one, and writes down what happened.
#[test]
#[ignore = "helper process for the interrupt tests; does nothing when run directly"]
fn interrupt_helper() {
    let Some(dir) = std::env::var_os("JIG_TEST_INTERRUPT_DIR").map(PathBuf::from) else { return };
    let script = std::fs::read_to_string(dir.join("script")).unwrap();
    if std::env::var_os("JIG_TEST_INTERRUPT_MODE").is_some_and(|mode| mode == "terminate") {
        return terminate_helper(&dir, &script);
    }
    let before = dispositions();
    let first = inherit(&script, &dir, &CancelToken::new());
    let restored = dispositions() == before;
    // Still alive: jig can go on to report, clean up and run more.
    let second = inherit("echo > after", &dir, &CancelToken::new());
    std::fs::write(dir.join("result"), format!("{first:?}\n{second:?}\nrestored={restored}\n")).unwrap();
}

struct Interrupted {
    dir: tempfile::TempDir,
    /// How the helper process ended.
    exit: std::process::ExitStatus,
    /// What the helper wrote down; empty if it did not get that far.
    result: String,
    /// The `#!` temporary file the script ran from, when it recorded one.
    script_path: Option<PathBuf>,
}

/// How the signal gets to the helper and its script.
#[derive(Clone, Copy)]
enum Delivery {
    /// `kill` on the helper's process group.
    Group(libc::c_int),
    /// The key is typed at a pseudo-terminal that is the helper's
    /// controlling terminal, and the kernel's terminal driver turns it into
    /// the signal for the foreground process group: an actual Ctrl-C.
    Typed(u8),
}

const CTRL_C: Delivery = Delivery::Typed(0x03);
const CTRL_BACKSLASH: Delivery = Delivery::Typed(0x1c);

/// Both ends of a new pseudo-terminal, or `None` where there is none to be had.
fn open_pty() -> Option<(std::fs::File, std::fs::File)> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::fs::OpenOptionsExt;
    // `ptsname` returns a pointer into static storage.
    static PTSNAME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    // SAFETY: plain libc calls on a descriptor that is owned right away; the
    // name is copied out while the lock is held.
    let (master, name) = unsafe {
        let fd = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
        if fd < 0 {
            return None;
        }
        let master = std::fs::File::from_raw_fd(fd);
        if libc::grantpt(master.as_raw_fd()) != 0 || libc::unlockpt(master.as_raw_fd()) != 0 {
            return None;
        }
        let _lock = PTSNAME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let name = libc::ptsname(master.as_raw_fd());
        if name.is_null() {
            return None;
        }
        (master, std::ffi::CStr::from_ptr(name).to_string_lossy().into_owned())
    };
    let slave = std::fs::OpenOptions::new().read(true).write(true).custom_flags(libc::O_NOCTTY).open(name).ok()?;
    Some((master, slave))
}

/// Start the helper in a process group of its own, wait until its script
/// says it is ready, then deliver the signal to that group. `None` when a
/// pseudo-terminal is needed and cannot be opened.
fn interrupt(script: &str, delivery: Delivery) -> Option<Interrupted> {
    use std::os::fd::AsRawFd;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("script"), script).unwrap();
    let log = |name: &str| std::fs::File::create(dir.path().join(name)).unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "tests::interrupt::interrupt_helper", "--ignored", "--nocapture", "--test-threads=1"])
        .env("JIG_TEST_INTERRUPT_DIR", dir.path())
        .stdout(log("helper.out"))
        .stderr(log("helper.err"));
    // Either way the helper leads a new process group, so that nothing sent
    // to that group can reach cargo or this process.
    let terminal = match delivery {
        Delivery::Group(_) => {
            command.stdin(Stdio::null()).process_group(0);
            None
        }
        Delivery::Typed(_) => {
            let Some((master, slave)) = open_pty() else {
                eprintln!("no pseudo-terminal available; skipping");
                return None;
            };
            // The terminal is the helper's stdin, which the script inherits.
            command.stdin(slave);
            Some(master)
        }
    };
    let own_terminal = terminal.is_some();
    // SAFETY: the closure only makes async-signal-safe calls.
    unsafe {
        command.pre_exec(move || {
            // The helper starts like a program run from an interactive
            // shell, whatever the environment of this test run ignores.
            libc::signal(libc::SIGINT, libc::SIG_DFL);
            libc::signal(libc::SIGQUIT, libc::SIG_DFL);
            if own_terminal {
                // A new session, with the pseudo-terminal (stdin) as its
                // controlling terminal and the helper in the foreground.
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let mut helper = command.spawn().unwrap();
    let group = helper.id() as libc::pid_t;
    assert!(group > 1);
    let logs = || {
        let read = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap_or_default();
        format!("helper stdout:\n{}\nhelper stderr:\n{}", read("helper.out"), read("helper.err"))
    };

    let deadline = Instant::now() + Duration::from_secs(60);
    while !dir.path().join("ready").exists() {
        if let Some(exit) = helper.try_wait().unwrap() {
            panic!("the helper ended before its script was ready: {exit:?}\n{}", logs());
        }
        assert!(Instant::now() < deadline, "the script never became ready\n{}", logs());
        std::thread::sleep(Duration::from_millis(10));
    }
    let script_path = std::fs::read_to_string(dir.path().join("script-path")).ok().map(|p| PathBuf::from(p.trim()));
    if let Some(path) = &script_path {
        assert!(path.exists(), "the temporary script exists while it runs");
    }

    match (delivery, &terminal) {
        (Delivery::Typed(key), Some(master)) => {
            // The key will interrupt the terminal's foreground process
            // group: make sure that is the helper's, and so not ours.
            // SAFETY: queries the terminal behind a descriptor we own.
            let foreground = unsafe { libc::tcgetpgrp(master.as_raw_fd()) };
            assert_eq!(foreground, group, "the helper's group is in the foreground of its terminal");
            // SAFETY: asks for our own process group.
            assert_ne!(foreground, unsafe { libc::getpgrp() });
            std::io::Write::write_all(&mut &*master, &[key]).unwrap();
        }
        (Delivery::Group(signal), _) => {
            // SAFETY: the target is the helper's process group, which only
            // it and its script belong to. The helper has not been waited
            // for, so the id cannot have been reused.
            assert_eq!(unsafe { libc::kill(-group, signal) }, 0);
        }
        (Delivery::Typed(_), None) => unreachable!("a typed key always has a terminal"),
    }

    let deadline = Instant::now() + Duration::from_secs(20);
    let exit = loop {
        if let Some(exit) = helper.try_wait().unwrap() {
            break exit;
        }
        if Instant::now() >= deadline {
            // SAFETY: as above.
            unsafe { libc::kill(-group, libc::SIGKILL) };
            let _ = helper.wait();
            panic!("the helper was still running 20 s after the signal\n{}", logs());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let result = std::fs::read_to_string(dir.path().join("result")).unwrap_or_default();
    if !exit.success() || result.is_empty() {
        eprintln!("{}", logs());
    }
    Some(Interrupted { dir, exit, result, script_path })
}

/// A `#!` script, so that there is a temporary file to clean up (`$0`).
const SLEEPER: &str = "#!/bin/sh\necho \"$0\" > script-path\necho > ready\nsleep 60\necho > not-interrupted\n";

/// Like a REPL: the key means something to the program, and it goes on.
/// (The loops spin without child processes so that only the shell is there
/// to receive the signal; they last until the signal arrives.)
const HANDLES_INT: &str = "trap 'echo > trapped; exit 0' INT\necho > ready\nwhile :; do :; done\n";
const HANDLES_QUIT: &str = "trap 'echo > trapped; exit 0' QUIT\necho > ready\nwhile :; do :; done\n";

fn assert_script_was_interrupted(outcome: &Interrupted) {
    assert!(outcome.exit.success(), "jig survived: {:?}", outcome.exit);
    // The script died of the signal; jig saw that, and then carried on.
    assert_eq!(outcome.result, "Signaled { signal: 2 }\nSuccess\nrestored=true\n");
    assert!(!outcome.dir.path().join("not-interrupted").exists());
    assert!(outcome.dir.path().join("after").exists());
    let script_path = outcome.script_path.as_ref().expect("the script recorded its path");
    assert!(script_path.file_name().unwrap().to_str().unwrap().starts_with("jig-"), "{script_path:?}");
    assert!(!script_path.exists(), "the temporary script was removed");
}

fn assert_script_handled_it(outcome: &Interrupted) {
    assert!(outcome.exit.success(), "jig survived: {:?}", outcome.exit);
    assert_eq!(outcome.result, "Success\nSuccess\nrestored=true\n");
    assert!(outcome.dir.path().join("trapped").exists());
}

#[test]
fn ctrl_c_ends_the_script_but_not_jig() {
    if skip_without_sh() {
        return;
    }
    let outcome = interrupt(SLEEPER, Delivery::Group(libc::SIGINT)).unwrap();
    assert_script_was_interrupted(&outcome);
}

#[test]
fn ctrl_c_ends_a_script_run_by_the_shell_setting() {
    if skip_without_sh() {
        return;
    }
    // `exec` makes the script's process the sleeper itself, so the outcome
    // does not depend on how a shell reacts to its child being interrupted.
    let outcome = interrupt("echo > ready\nexec sleep 60\n", Delivery::Group(libc::SIGINT)).unwrap();
    assert!(outcome.exit.success(), "jig survived Ctrl-C: {:?}", outcome.exit);
    assert_eq!(outcome.result, "Signaled { signal: 2 }\nSuccess\nrestored=true\n");
}

#[test]
fn a_script_that_handles_ctrl_c_decides_the_outcome() {
    if skip_without_sh() {
        return;
    }
    let outcome = interrupt(HANDLES_INT, Delivery::Group(libc::SIGINT)).unwrap();
    assert_script_handled_it(&outcome);

    // The handler's exit code is the script's.
    let script = "trap 'exit 7' INT\necho > ready\nwhile :; do :; done\n";
    let outcome = interrupt(script, Delivery::Group(libc::SIGINT)).unwrap();
    assert!(outcome.exit.success());
    assert_eq!(outcome.result, "Failed { code: 7 }\nSuccess\nrestored=true\n");
}

#[test]
fn ctrl_backslash_is_left_to_the_script_too() {
    if skip_without_sh() {
        return;
    }
    // Handled by the script, so that nothing dumps core in a passing run.
    let outcome = interrupt(HANDLES_QUIT, Delivery::Group(libc::SIGQUIT)).unwrap();
    assert_script_handled_it(&outcome);
}

// The same again, with the keys typed at a terminal.

#[test]
fn typing_ctrl_c_at_the_terminal_ends_the_script_but_not_jig() {
    if skip_without_sh() {
        return;
    }
    if let Some(outcome) = interrupt(SLEEPER, CTRL_C) {
        assert_script_was_interrupted(&outcome);
    }
}

#[test]
fn typing_ctrl_c_at_the_terminal_reaches_a_script_that_handles_it() {
    if skip_without_sh() {
        return;
    }
    if let Some(outcome) = interrupt(HANDLES_INT, CTRL_C) {
        assert_script_handled_it(&outcome);
    }
}

#[test]
fn typing_ctrl_backslash_at_the_terminal_reaches_a_script_that_handles_it() {
    if skip_without_sh() {
        return;
    }
    if let Some(outcome) = interrupt(HANDLES_QUIT, CTRL_BACKSLASH) {
        assert_script_handled_it(&outcome);
    }
}

// ---- SIGTERM to jig itself -------------------------------------------------

static TERMINATION: std::sync::OnceLock<CancelToken> = std::sync::OnceLock::new();
static TERMINATIONS_HANDLED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// What the binary does on SIGTERM: cancel the run.
extern "C" fn on_terminate(_: libc::c_int) {
    TERMINATIONS_HANDLED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if let Some(token) = TERMINATION.get() {
        token.cancel();
    }
}

/// The helper as jig with a SIGTERM handler: it runs the script until the
/// handler cancels the run, then writes down how that went.
fn terminate_helper(dir: &Path, script: &str) {
    let token = TERMINATION.get_or_init(CancelToken::new).clone();
    let handler = on_terminate as extern "C" fn(libc::c_int) as libc::sighandler_t;
    // SAFETY: the handler only touches atomics.
    unsafe { libc::signal(libc::SIGTERM, handler) };
    // SAFETY: asks for this process's own ids.
    let leader = unsafe { libc::getpgrp() == libc::getpid() };
    let status = inherit(script, dir, &token);
    let handler_restored = disposition(libc::SIGTERM) == handler;
    let handled = TERMINATIONS_HANDLED.load(std::sync::atomic::Ordering::SeqCst);
    let result = format!("{status:?}\nleader={leader}\nhandled={handled}\nhandler_restored={handler_restored}\n");
    std::fs::write(dir.join("result"), result).unwrap();
}

/// A script whose shell is waiting for a child of its own: the case where
/// stopping the shell alone leaves something running.
const WAITS_FOR_A_CHILD: &str = "sleep 60 &\necho $! > sleep-pid\necho > ready\nwait\necho > not-terminated\n";

fn process_exists(pid: libc::pid_t) -> bool {
    // SAFETY: signal 0 only checks for existence.
    unsafe { libc::kill(pid, 0) == 0 }
}

fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct Terminated {
    dir: tempfile::TempDir,
    exit: std::process::ExitStatus,
    result: String,
    /// The `sleep` the script started.
    sleeper: libc::pid_t,
    /// The process group the helper ran in.
    group: libc::pid_t,
}

/// Start the helper (as the leader of a new process group, or as a member
/// of one that a wrapper shell leads), wait until its script is ready, and
/// send SIGTERM to the helper process alone, as `kill <jig pid>` would.
fn terminate(leader: bool) -> Terminated {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("script"), WAITS_FOR_A_CHILD).unwrap();
    let log = |name: &str| std::fs::File::create(dir.path().join(name)).unwrap();
    let helper_args = ["--exact", "tests::interrupt::interrupt_helper", "--ignored", "--nocapture", "--test-threads=1"];
    let exe = std::env::current_exe().unwrap();
    let mut command = if leader {
        let mut command = Command::new(&exe);
        command.args(helper_args);
        command
    } else {
        // The wrapper leads the group and outlives the helper, unless the
        // group is signalled as a whole.
        let mut command = Command::new("sh");
        command.args(["-c", "\"$@\" &\necho $! > helper-pid\nwait\necho > wrapper-finished\n", "sh"]);
        command.arg(&exe).args(helper_args);
        command
    };
    command
        .current_dir(dir.path())
        .env("JIG_TEST_INTERRUPT_DIR", dir.path())
        .env("JIG_TEST_INTERRUPT_MODE", "terminate")
        .stdin(Stdio::null())
        .stdout(log("helper.out"))
        .stderr(log("helper.err"))
        // A new group either way: nothing here can reach cargo or this process.
        .process_group(0);
    let mut child = command.spawn().unwrap();
    let group = child.id() as libc::pid_t;
    assert!(group > 1);
    let logs = || {
        let read = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap_or_default();
        format!("helper stdout:\n{}\nhelper stderr:\n{}", read("helper.out"), read("helper.err"))
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    while !dir.path().join("ready").exists() {
        if let Some(exit) = child.try_wait().unwrap() {
            panic!("the helper ended before its script was ready: {exit:?}\n{}", logs());
        }
        assert!(Instant::now() < deadline, "the script never became ready\n{}", logs());
        std::thread::sleep(Duration::from_millis(10));
    }
    let pid_in =
        |file: &str| -> libc::pid_t { std::fs::read_to_string(dir.path().join(file)).unwrap().trim().parse().unwrap() };
    let sleeper = pid_in("sleep-pid");
    let helper = if leader { group } else { pid_in("helper-pid") };
    assert!(helper > 1 && process_exists(sleeper));

    // SAFETY: one process is signalled, the helper, which is still running
    // (its script is) and is a descendant that only this test started.
    assert_eq!(unsafe { libc::kill(helper, libc::SIGTERM) }, 0);

    let deadline = Instant::now() + Duration::from_secs(20);
    let exit = loop {
        if let Some(exit) = child.try_wait().unwrap() {
            break exit;
        }
        if Instant::now() >= deadline {
            // SAFETY: the group is the one created above; its leader has
            // not been waited for.
            unsafe { libc::kill(-group, libc::SIGKILL) };
            let _ = child.wait();
            panic!("still running 20 s after SIGTERM\n{}", logs());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let result = std::fs::read_to_string(dir.path().join("result")).unwrap_or_default();
    if !exit.success() || result.is_empty() {
        eprintln!("{}", logs());
    }
    Terminated { dir, exit, result, sleeper, group }
}

#[test]
fn sigterm_to_jig_stops_everything_the_script_started() {
    if skip_without_sh() {
        return;
    }
    let outcome = terminate(true);
    assert!(outcome.exit.success(), "jig survived its own SIGTERM to the group: {:?}", outcome.exit);
    // The handler ran once, for the signal sent from outside; the one jig
    // sent to its group did not reach it, and the handler is back in place.
    assert_eq!(outcome.result, "Cancelled\nleader=true\nhandled=1\nhandler_restored=true\n");
    assert!(!outcome.dir.path().join("not-terminated").exists());
    let stopped = (0..300).any(|_| {
        std::thread::sleep(Duration::from_millis(10));
        !process_exists(outcome.sleeper)
    });
    if !stopped {
        // SAFETY: the script's own `sleep`, still running.
        unsafe { libc::kill(outcome.sleeper, libc::SIGKILL) };
    }
    assert!(stopped, "the script's `sleep` outlived jig");
    // Nothing is left in jig's process group.
    // SAFETY: signal 0 to a group only checks whether it has members.
    wait_until("the process group is empty", || unsafe { libc::kill(-outcome.group, 0) != 0 });
}

#[test]
fn sigterm_in_a_group_that_jig_does_not_lead_stops_only_the_script() {
    if skip_without_sh() {
        return;
    }
    let outcome = terminate(false);
    assert!(outcome.exit.success(), "the wrapper shell ended normally: {:?}", outcome.exit);
    assert_eq!(outcome.result, "Cancelled\nleader=false\nhandled=1\nhandler_restored=true\n");
    assert!(!outcome.dir.path().join("not-terminated").exists());
    // The group was not signalled: its leader lived to finish, and so did
    // what the script had started, as before.
    assert!(outcome.dir.path().join("wrapper-finished").exists());
    let survived = process_exists(outcome.sleeper);
    // SAFETY: the script's own `sleep`, which nothing else will stop.
    unsafe { libc::kill(outcome.sleeper, libc::SIGKILL) };
    assert!(survived, "only the script's shell is signalled when the group is not jig's");
}
