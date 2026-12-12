//! Helpers shared by the end-to-end tests: temporary projects, running the
//! real `jig` binary in a controlled environment, and small assertions.
//!
//! Every integration test file includes this module with `mod common;`, so
//! not every helper is used by every file.
#![allow(dead_code)]

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Path of the binary under test.
pub fn jig_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_jig"))
}

/// Root of the repository (for the demo fixture).
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Directory of the demo project.
pub fn demo_dir() -> PathBuf {
    repo_root().join("examples/demo")
}

/// True if `program` is found on `PATH`.
pub fn have(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
        .unwrap_or(false)
}

/// Is any process of the group `pgid` still running? Asked of the `kill`
/// program, then of `/proc` where there is one: a process that has ended but
/// that nobody has waited for (a zombie) still answers signal 0, and in a
/// container whose first process never reaps the orphans it adopts, every
/// killed grandchild stays that way.
#[cfg(unix)]
pub fn group_alive(pgid: u32) -> bool {
    let signalled = Command::new("kill")
        .args(["-0", "--", &format!("-{pgid}")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    let Ok(entries) = std::fs::read_dir("/proc") else { return signalled };
    // `pid (name) state ppid pgrp ...`: the name may hold spaces and brackets.
    let state_and_group = |stat: String| -> Option<(String, u32)> {
        let mut fields = stat.get(stat.rfind(')')? + 1..)?.split_ascii_whitespace();
        Some((fields.next()?.to_string(), fields.nth(1)?.parse().ok()?))
    };
    let members: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.file_name().to_str().is_some_and(|name| name.bytes().all(|b| b.is_ascii_digit())))
        .filter_map(|entry| state_and_group(std::fs::read_to_string(entry.path().join("stat")).ok()?))
        .filter(|(_, group)| *group == pgid)
        .map(|(state, _)| state)
        .collect();
    // Without a usable /proc, signal 0 is all there is to go by.
    signalled && (members.is_empty() || members.iter().any(|state| state != "Z"))
}

/// Skip the current test (return early) when a program is missing.
#[allow(unused_macros)]
macro_rules! require {
    ($($program:expr),+) => {
        $(
            if !$crate::common::have($program) {
                eprintln!("skipping: `{}` is not installed", $program);
                return;
            }
        )+
    };
}

/// A temporary project directory holding a jigfile and friends.
pub struct Project {
    dir: tempfile::TempDir,
}

impl Project {
    /// A project whose root `jigfile` has the given contents.
    pub fn new(jigfile: &str) -> Project {
        let project = Project::empty();
        project.file("jigfile", jigfile);
        project
    }

    /// An empty directory with `home/` and `tmp/` subdirectories (used as
    /// `HOME` and `TMPDIR` for the runs).
    pub fn empty() -> Project {
        let dir = tempfile::Builder::new().prefix("jig-e2e-").tempdir().expect("create temp dir");
        std::fs::create_dir_all(dir.path().join(".home")).expect("create home");
        std::fs::create_dir_all(dir.path().join(".tmp")).expect("create tmp");
        Project { dir }
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn join(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }

    /// Write a file (creating parent directories).
    pub fn file(&self, rel: &str, contents: &str) -> &Self {
        self.bytes(rel, contents.as_bytes())
    }

    pub fn bytes(&self, rel: &str, contents: &[u8]) -> &Self {
        let path = self.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent dir");
        }
        std::fs::write(&path, contents).expect("write file");
        self
    }

    pub fn mkdir(&self, rel: &str) -> &Self {
        std::fs::create_dir_all(self.join(rel)).expect("mkdir");
        self
    }

    pub fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.join(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"))
    }

    pub fn exists(&self, rel: &str) -> bool {
        self.join(rel).exists()
    }

    /// The directory used as `TMPDIR` for runs.
    pub fn tmpdir(&self) -> PathBuf {
        self.join(".tmp")
    }

    /// Entries left in the run's `TMPDIR`.
    pub fn tmp_entries(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.tmpdir())
            .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
            .unwrap_or_default();
        names.sort();
        names
    }

    /// A `jig` invocation running in the project root.
    pub fn jig(&self) -> Jig {
        Jig::new(self.path(), self.path())
    }

    /// A `jig` invocation running in a subdirectory of the project.
    pub fn jig_in(&self, rel: &str) -> Jig {
        Jig::new(&self.join(rel), self.path())
    }
}

/// A builder for one run of the binary.
pub struct Jig {
    cwd: PathBuf,
    args: Vec<OsString>,
    env: Vec<(OsString, OsString)>,
    remove_env: Vec<OsString>,
    stdin: Option<Vec<u8>>,
    timeout: Duration,
    /// Keeps a private `HOME`/`TMPDIR` alive for runs outside a [`Project`].
    _home: Option<std::sync::Arc<tempfile::TempDir>>,
}

impl Jig {
    /// `home` is the directory under which `.home` and `.tmp` live.
    pub fn new(cwd: &Path, home: &Path) -> Jig {
        let mut env: Vec<(OsString, OsString)> = vec![
            ("NO_COLOR".into(), "1".into()),
            ("COLUMNS".into(), "80".into()),
            ("HOME".into(), home.join(".home").into()),
            ("TMPDIR".into(), home.join(".tmp").into()),
            ("LC_ALL".into(), "C.UTF-8".into()),
        ];
        if let Some(path) = std::env::var_os("PATH") {
            env.push(("PATH".into(), path));
        }
        Jig {
            cwd: cwd.to_path_buf(),
            args: Vec::new(),
            env,
            remove_env: Vec::new(),
            stdin: None,
            timeout: TIMEOUT,
            _home: None,
        }
    }

    /// A `jig` invocation in an arbitrary directory (e.g. the demo).
    pub fn at(cwd: &Path) -> Jig {
        let home = tempfile::Builder::new().prefix("jig-e2e-home-").tempdir().expect("temp home");
        std::fs::create_dir_all(home.path().join(".home")).expect("home");
        std::fs::create_dir_all(home.path().join(".tmp")).expect("tmp");
        let mut jig = Jig::new(cwd, home.path());
        jig._home = Some(std::sync::Arc::new(home));
        jig
    }

    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn env(mut self, key: &str, value: impl Into<OsString>) -> Self {
        let key: OsString = key.into();
        self.env.retain(|(k, _)| *k != key);
        self.env.push((key, value.into()));
        self
    }

    /// Remove a variable from the controlled environment.
    pub fn env_remove(mut self, key: &str) -> Self {
        let key: OsString = key.into();
        self.env.retain(|(k, _)| *k != key);
        self.remove_env.push(key);
        self
    }

    /// Colour tests: drop `NO_COLOR` so `--color`/`CLICOLOR_FORCE` decide.
    pub fn colorful(self) -> Self {
        self.env_remove("NO_COLOR")
    }

    pub fn stdin(mut self, input: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(input.into());
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The configured `Command` (for tests that need to manage the child).
    pub fn command(&self) -> Command {
        let mut cmd = Command::new(jig_bin());
        cmd.args(&self.args).current_dir(&self.cwd).env_clear();
        for (k, v) in &self.env {
            cmd.env(k, v);
        }
        cmd
    }

    /// Run to completion (killing the process after the timeout).
    pub fn run(self) -> Output {
        let mut cmd = self.command();
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        cmd.stdin(if self.stdin.is_some() { Stdio::piped() } else { Stdio::null() });
        let start = Instant::now();
        let mut child = cmd.spawn().expect("spawn jig");
        let stdin_thread = self.stdin.map(|input| {
            let mut pipe = child.stdin.take().expect("stdin pipe");
            std::thread::spawn(move || {
                let _ = pipe.write_all(&input);
            })
        });
        let out_thread = read_all(child.stdout.take().expect("stdout pipe"));
        let err_thread = read_all(child.stderr.take().expect("stderr pipe"));
        let status = wait_with_timeout(&mut child, self.timeout);
        let elapsed = start.elapsed();
        if let Some(t) = stdin_thread {
            let _ = t.join();
        }
        let stdout = out_thread.join().expect("stdout reader");
        let stderr = err_thread.join().expect("stderr reader");
        let (code, signal, timed_out) = match status {
            Some(status) => (status.code(), signal_of(&status), false),
            None => (None, None, true),
        };
        let args = self.args.iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>().join(" ");
        Output { args, code, signal, timed_out, stdout_bytes: stdout, stderr_bytes: stderr, elapsed }
    }
}

pub const TIMEOUT: Duration = Duration::from_secs(60);

fn read_all(mut pipe: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = pipe.read_to_end(&mut buf);
        buf
    })
}

/// Wait for the child; kill it after `timeout`. `None` means it timed out.
pub fn wait_with_timeout(child: &mut Child, timeout: Duration) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => panic!("wait for jig: {e}"),
        }
    }
}

#[cfg(unix)]
fn signal_of(status: &std::process::ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    status.signal()
}

#[cfg(not(unix))]
fn signal_of(_status: &std::process::ExitStatus) -> Option<i32> {
    None
}

/// The result of one run.
pub struct Output {
    pub args: String,
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub timed_out: bool,
    pub stdout_bytes: Vec<u8>,
    pub stderr_bytes: Vec<u8>,
    pub elapsed: Duration,
}

impl Output {
    pub fn stdout(&self) -> String {
        String::from_utf8_lossy(&self.stdout_bytes).into_owned()
    }

    pub fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.stderr_bytes).into_owned()
    }

    fn describe(&self) -> String {
        format!(
            "jig {}\n--- exit: {:?} signal: {:?} timed out: {}\n--- stdout:\n{}\n--- stderr:\n{}",
            self.args,
            self.code,
            self.signal,
            self.timed_out,
            self.stdout(),
            self.stderr()
        )
    }

    #[track_caller]
    pub fn code(&self, expected: i32) -> &Self {
        assert_eq!(self.code, Some(expected), "unexpected exit code\n{}", self.describe());
        self
    }

    #[track_caller]
    pub fn ok(&self) -> &Self {
        self.code(0)
    }

    #[track_caller]
    pub fn stdout_is(&self, expected: &str) -> &Self {
        assert_eq!(self.stdout(), expected, "unexpected stdout\n{}", self.describe());
        self
    }

    #[track_caller]
    pub fn stdout_has(&self, needle: &str) -> &Self {
        assert!(self.stdout().contains(needle), "stdout lacks {needle:?}\n{}", self.describe());
        self
    }

    #[track_caller]
    pub fn stdout_lacks(&self, needle: &str) -> &Self {
        assert!(!self.stdout().contains(needle), "stdout unexpectedly has {needle:?}\n{}", self.describe());
        self
    }

    #[track_caller]
    pub fn stderr_has(&self, needle: &str) -> &Self {
        assert!(self.stderr().contains(needle), "stderr lacks {needle:?}\n{}", self.describe());
        self
    }

    #[track_caller]
    pub fn stderr_lacks(&self, needle: &str) -> &Self {
        assert!(!self.stderr().contains(needle), "stderr unexpectedly has {needle:?}\n{}", self.describe());
        self
    }

    #[track_caller]
    pub fn stderr_is(&self, expected: &str) -> &Self {
        assert_eq!(self.stderr(), expected, "unexpected stderr\n{}", self.describe());
        self
    }

    #[track_caller]
    pub fn stdout_empty(&self) -> &Self {
        assert!(self.stdout_bytes.is_empty(), "stdout should be empty\n{}", self.describe());
        self
    }

    #[track_caller]
    pub fn stderr_empty(&self) -> &Self {
        assert!(self.stderr_bytes.is_empty(), "stderr should be empty\n{}", self.describe());
        self
    }

    /// Lines of stdout.
    pub fn lines(&self) -> Vec<String> {
        self.stdout().lines().map(str::to_string).collect()
    }
}

/// True if the text contains an ANSI escape sequence.
pub fn has_ansi(text: &str) -> bool {
    text.contains('\u{1b}')
}
