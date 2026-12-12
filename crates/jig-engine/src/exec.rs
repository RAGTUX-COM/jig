//! Running scripts and backtick commands as child processes.

use crate::interrupt::{self, IgnoreInterrupts};
use jig_model::{CancelToken, StepStatus, Stream};
use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// What a recipe's script is connected to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum StdioMode {
    /// The script inherits jig's stdin, stdout and stderr and stays in jig's
    /// foreground process group. Used by the CLI.
    ///
    /// While the script runs, jig ignores SIGINT and SIGQUIT, as `system(3)`
    /// does: Ctrl-C reaches the script, and its exit status is the outcome.
    #[default]
    Inherit,
    /// Stdin is empty; stdout and stderr are reported as `RunEvent::Output`.
    /// The script runs in its own process group.
    Capture,
}

/// How often the cancel token is polled while a child runs.
const POLL: Duration = Duration::from_millis(20);
/// How long after SIGTERM a cancelled child is sent SIGKILL.
const KILL_AFTER: Duration = Duration::from_secs(2);
/// After the child exits, output from processes it left behind is still
/// forwarded until it has been quiet for this long...
const QUIET_GRACE: Duration = Duration::from_millis(300);
/// ...or until this much time has passed since the exit.
const HARD_GRACE: Duration = Duration::from_secs(5);

/// A rendered script and where to run it.
pub(crate) struct Script<'a> {
    pub text: &'a str,
    /// The interpreter and its leading arguments; the script is appended.
    pub shell: &'a [String],
    pub cwd: &'a Path,
    /// Added to the inherited environment.
    pub env: &'a [(String, String)],
    /// Run the text from a file through its `#!` line, not with `shell`.
    pub as_file: bool,
}

/// Why a script did not start.
#[derive(Debug)]
pub(crate) struct StartError {
    pub message: String,
    /// The system refused the script because this entry of its `env` is
    /// larger than one string passed to a program may be. `message` then
    /// starts with a predicate, such as "too large to pass ...", for the
    /// caller to put a subject before: it knows where the value is from.
    pub oversized: Option<usize>,
}

impl StartError {
    /// The failure as the outcome of the step, when there is nothing to
    /// add to its message.
    pub(crate) fn into_status(self) -> StepStatus {
        StepStatus::Error { message: self.message }
    }
}

/// As [`try_run_script`], with a failure to start as the status.
#[cfg(test)]
pub(crate) fn run_script(
    script: &Script<'_>,
    stdio: StdioMode,
    cancel: &CancelToken,
    output: &mut dyn FnMut(Stream, String),
) -> StepStatus {
    try_run_script(script, stdio, cancel, output).unwrap_or_else(StartError::into_status)
}

/// Run a script to completion, forwarding captured output through `output`.
pub(crate) fn try_run_script(
    script: &Script<'_>,
    stdio: StdioMode,
    cancel: &CancelToken,
    output: &mut dyn FnMut(Stream, String),
) -> Result<StepStatus, StartError> {
    if cancel.is_cancelled() {
        return Ok(StepStatus::Cancelled);
    }
    let capture = stdio == StdioMode::Capture;
    // With inherited stdio the script shares jig's foreground process group,
    // so the terminal's Ctrl-C reaches it directly. jig stays out of the way
    // until the script is done and reports what became of it.
    let _interrupts = (!capture).then(IgnoreInterrupts::begin);
    if !script.as_file {
        let mut command = shell_command(script).map_err(|message| StartError { message, oversized: None })?;
        return match start(&mut command, script, capture, false) {
            Ok(child) => Ok(supervise(child, capture, cancel, output)),
            Err(error) => Err(error.into()),
        };
    }
    run_file(script, capture, cancel, output)
    // On every path out of here a `#!` script file is removed first, and
    // then `_interrupts` is dropped, restoring the signal dispositions.
}

/// Run a `#!` script from a temporary file.
#[cfg(unix)]
fn run_file(
    script: &Script<'_>,
    capture: bool,
    cancel: &CancelToken,
    output: &mut dyn FnMut(Stream, String),
) -> Result<StepStatus, StartError> {
    let failed = |message: String| StartError { message, oversized: None };
    let dirs = script_dirs();
    for (attempt, dir) in dirs.iter().enumerate() {
        let last = attempt + 1 == dirs.len();
        let temp = match TempScript::create(script.text, dir) {
            Ok(temp) => temp,
            Err(_) if !last => continue,
            Err(e) => return Err(failed(format!("could not write a temporary script: {e}"))),
        };
        let mut command = Command::new(&temp.path);
        match start(&mut command, script, capture, false) {
            Ok(child) => return Ok(supervise(child, capture, cancel, output)),
            // The directory does not allow running files: try the next one.
            Err(error) if error.denied && !last => continue,
            Err(error) => return Err(error.into()),
        }
        // `temp` is dropped here, removing the file, on every path.
    }
    Err(failed("could not write a temporary script: no directory to put it in".to_string()))
}

#[cfg(not(unix))]
fn run_file(
    _: &Script<'_>,
    _: bool,
    _: &CancelToken,
    _: &mut dyn FnMut(Stream, String),
) -> Result<StepStatus, StartError> {
    Err(StartError { message: "`#!` scripts are not supported on this platform".to_string(), oversized: None })
}

/// Connect `command` for the stdio mode and start it.
fn start(command: &mut Command, script: &Script<'_>, capture: bool, backtick: bool) -> Result<Child, SpawnError> {
    if capture {
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        own_process_group(command);
    }
    interrupt::default_in_child(command, !capture);
    spawn(command, script.cwd, script.env, backtick)
}

/// Run the command `script` with its shell and return its stdout without
/// one trailing newline. A failure message includes what the command wrote
/// to stderr.
pub(crate) fn run_backtick(script: &Script<'_>, stdio: StdioMode, cancel: &CancelToken) -> Result<String, StartError> {
    let failed = |message: String| StartError { message, oversized: None };
    if cancel.is_cancelled() {
        return Err(failed("cancelled".to_string()));
    }
    let (cwd, env) = (script.cwd, script.env);
    let mut command = shell_command(script).map_err(failed)?;
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    // When jig captures, nothing else can interrupt the command, so it gets
    // its own group to be killed as a whole. Otherwise it stays in the
    // foreground group and Ctrl-C reaches it directly.
    let own_group = stdio == StdioMode::Capture;
    if own_group {
        own_process_group(&mut command);
    }
    interrupt::default_in_child(&mut command, false);
    let child = spawn(&mut command, cwd, env, true).map_err(StartError::from)?;
    let (mut stdout, mut stderr) = (String::new(), String::new());
    let status = supervise(child, own_group, cancel, &mut |stream, data| match stream {
        Stream::Stdout => stdout.push_str(&data),
        Stream::Stderr => stderr.push_str(&data),
    });
    let detail = |what: String| {
        let stderr = stderr.trim();
        if stderr.is_empty() { what } else { format!("{what}: {stderr}") }
    };
    match status {
        StepStatus::Success => {
            if stdout.ends_with('\n') {
                stdout.pop();
                if stdout.ends_with('\r') {
                    stdout.pop();
                }
            }
            Ok(stdout)
        }
        StepStatus::Failed { code } => Err(failed(detail(format!("command failed with exit code {code}")))),
        StepStatus::Signaled { signal } => Err(failed(detail(format!("command was killed by signal {signal}")))),
        StepStatus::Cancelled => Err(failed("cancelled".to_string())),
        StepStatus::Error { message } => Err(failed(message)),
    }
}

fn shell_command(script: &Script<'_>) -> Result<Command, String> {
    let (program, args) = script.shell.split_first().ok_or("the `shell` setting is an empty list")?;
    let mut command = Command::new(program);
    command.args(args).arg(script.text);
    Ok(command)
}

/// Why a command could not be started.
struct SpawnError {
    /// The system refused to run the file (as in a directory mounted `noexec`).
    denied: bool,
    message: String,
    /// See [`StartError::oversized`].
    oversized: Option<usize>,
}

impl SpawnError {
    fn new(message: String) -> SpawnError {
        SpawnError { denied: false, message, oversized: None }
    }
}

impl From<SpawnError> for StartError {
    fn from(error: SpawnError) -> StartError {
        StartError { message: error.message, oversized: error.oversized }
    }
}

/// Variables that carry interpolated values to a script (see
/// [`render`](crate::render)) and that jig itself inherited, because it was
/// started by a recipe of another jig. They mean nothing to this script.
fn inherited_script_values() -> Vec<std::ffi::OsString> {
    std::env::vars_os()
        .map(|(name, _)| name)
        .filter(|name| name.to_str().is_some_and(|name| name.starts_with(crate::render::VARIABLE_PREFIX)))
        .collect()
}

/// Start `command` in `cwd` with `env` added. `backtick` only shapes messages.
fn spawn(command: &mut Command, cwd: &Path, env: &[(String, String)], backtick: bool) -> Result<Child, SpawnError> {
    if !cwd.is_dir() {
        return Err(SpawnError::new(format!("working directory `{}` does not exist", cwd.display())));
    }
    command.current_dir(cwd);
    for name in inherited_script_values() {
        command.env_remove(name);
    }
    command.envs(env.iter().map(|(name, value)| (name, value)));
    let mut delay = Duration::from_millis(1);
    let mut attempts = 0;
    loop {
        match command.spawn() {
            Ok(child) => return Ok(child),
            // A freshly written `#!` script can still be open for writing in a
            // process forked by another thread; that clears within moments.
            Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy && attempts < 10 => {
                attempts += 1;
                thread::sleep(delay);
                delay *= 2;
            }
            Err(e) if e.kind() == io::ErrorKind::ArgumentListTooLong => {
                return Err(too_large(command, env, &e, backtick));
            }
            Err(e) => {
                let program = command.get_program().to_string_lossy().into_owned();
                // Only a `#!` script is run without arguments.
                let shebang = command.get_args().len() == 0;
                let hint = match e.kind() {
                    io::ErrorKind::NotFound if shebang => " (is the interpreter named on the `#!` line installed?)",
                    io::ErrorKind::PermissionDenied if shebang => {
                        " (the directory for temporary files may not allow running them; point TMPDIR at one that does)"
                    }
                    _ => "",
                };
                let denied = shebang && e.kind() == io::ErrorKind::PermissionDenied;
                let message = format!("could not run `{program}`: {e}{hint}");
                return Err(SpawnError { denied, message, oversized: None });
            }
        }
    }
}

/// The largest single argument or environment string Linux accepts (32
/// pages of 4 KiB, with its terminator). Other systems only limit the
/// total, and more generously.
const SINGLE_ARGUMENT_LIMIT: usize = 128 * 1024;

/// What to say when the system refuses a command for its size (E2BIG).
fn too_large(command: &Command, env: &[(String, String)], error: &io::Error, backtick: bool) -> SpawnError {
    let program = command.get_program().to_string_lossy().into_owned();
    // A script or backtick command is the last argument of its shell.
    match command.get_args().last().map(|text| text.len()) {
        Some(size) if size + 1 >= SINGLE_ARGUMENT_LIMIT && backtick => {
            return SpawnError::new(format!(
                "command is too large to pass to `{program}` as one argument ({} KiB)",
                size / 1024
            ));
        }
        Some(size) if size + 1 >= SINGLE_ARGUMENT_LIMIT => {
            return SpawnError::new(format!(
                "the script is too large to pass to `{program}` as one argument ({} KiB); \
                 start the recipe with a `#!` line, such as `#!/bin/sh`, so that it runs from a file",
                size / 1024
            ));
        }
        _ => {}
    }
    // An environment string is `name=value` and its terminator. Of two
    // entries with one name the later is the one that is passed.
    let size = |(name, value): &(String, String)| name.len() + value.len() + 2;
    let largest = env
        .iter()
        .enumerate()
        .filter(|(at, (name, _))| !env[at + 1..].iter().any(|(later, _)| later == name))
        .max_by_key(|(_, entry)| size(entry));
    match largest {
        Some((at, entry)) if size(entry) > SINGLE_ARGUMENT_LIMIT => SpawnError {
            denied: false,
            message: format!(
                "too large to pass to a {}: it is {} KiB, and the system takes at most {} KiB in one value",
                if backtick { "command" } else { "script" },
                entry.1.len() / 1024,
                SINGLE_ARGUMENT_LIMIT / 1024
            ),
            oversized: Some(at),
        },
        _ => SpawnError::new(format!(
            "could not run `{program}`: {error}; the script, its parameters and the environment \
             together are more than the system can pass to a program"
        )),
    }
}

#[cfg(unix)]
fn own_process_group(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

#[cfg(not(unix))]
fn own_process_group(_command: &mut Command) {}

enum Message {
    Output(Stream, String),
    /// One of the output pipes reached end of file.
    Closed,
    /// The child has exited (and, on unix, has not been reaped yet).
    Exited,
}

/// Wait for `child`, forwarding its piped output and honouring `cancel`.
///
/// `own_group` says the child leads its own process group, so cancellation
/// signals that whole group. Otherwise the child shares jig's group, and
/// cancellation reaches as far as [`interrupt::terminate_in_shared_group`]
/// says; the kill that follows if it does not stop is for the child alone,
/// since jig cannot shield itself from that one.
fn supervise(
    mut child: Child,
    own_group: bool,
    cancel: &CancelToken,
    output: &mut dyn FnMut(Stream, String),
) -> StepStatus {
    let (tx, rx) = mpsc::channel::<Message>();
    let mut open_pipes = 0;
    if let Some(pipe) = child.stdout.take() {
        open_pipes += 1;
        pump(pipe, Stream::Stdout, tx.clone());
    }
    if let Some(pipe) = child.stderr.take() {
        open_pipes += 1;
        pump(pipe, Stream::Stderr, tx.clone());
    }
    watch_exit(&child, tx);

    let mut exited_at: Option<Instant> = None;
    let mut last_output = Instant::now();
    let mut terminated_at: Option<Instant> = None;
    let mut killed = false;
    loop {
        if let Some(at) = exited_at {
            if open_pipes == 0 {
                break;
            }
            // The child is gone but something it started still holds a pipe.
            let abandoned = last_output.elapsed() >= QUIET_GRACE || at.elapsed() >= HARD_GRACE;
            if terminated_at.is_none() && abandoned {
                break;
            }
            if killed {
                break;
            }
        }
        match rx.recv_timeout(POLL) {
            Ok(Message::Output(stream, data)) => {
                last_output = Instant::now();
                output(stream, data);
            }
            Ok(Message::Closed) => open_pipes -= 1,
            Ok(Message::Exited) => {
                exited_at = Some(Instant::now());
                last_output = Instant::now();
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if exited_at.is_none() && poll_exited(&mut child) {
                    exited_at = Some(Instant::now());
                    last_output = Instant::now();
                }
            }
            // Every thread is gone. Normally the exit has been seen by now;
            // where it cannot be watched for, fall back to polling.
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if exited_at.is_some() {
                    break;
                }
                thread::sleep(POLL);
                if poll_exited(&mut child) {
                    exited_at = Some(Instant::now());
                    open_pipes = 0;
                }
            }
        }
        if cancel.is_cancelled() {
            // Until the child is reaped below its pid, and so its group id,
            // cannot be reused: signalling it here is safe even after exit.
            match terminated_at {
                None => {
                    terminated_at = Some(Instant::now());
                    signal(&mut child, own_group, false);
                }
                Some(at) if !killed && at.elapsed() >= KILL_AFTER => {
                    killed = true;
                    signal(&mut child, own_group, true);
                }
                Some(_) => {}
            }
        }
    }
    // Drain what the readers have already decoded, so no output is lost
    // between the last pipe closing and the exit notification.
    while let Ok(message) = rx.try_recv() {
        if let Message::Output(stream, data) = message {
            output(stream, data);
        }
    }
    let status = child.wait();
    if terminated_at.is_some() {
        return StepStatus::Cancelled;
    }
    match status {
        Ok(status) => exit_status(status),
        Err(e) => StepStatus::Error { message: format!("could not wait for the script: {e}") },
    }
}

fn exit_status(status: ExitStatus) -> StepStatus {
    if status.success() {
        return StepStatus::Success;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return StepStatus::Signaled { signal };
        }
    }
    StepStatus::Failed { code: status.code().unwrap_or(1) }
}

/// Forward a pipe to the channel as text, as soon as bytes arrive.
fn pump(mut pipe: impl Read + Send + 'static, stream: Stream, tx: mpsc::Sender<Message>) {
    thread::spawn(move || {
        let mut decoder = Utf8Decoder::default();
        let mut buffer = [0u8; 8192];
        loop {
            match pipe.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    let text = decoder.push(&buffer[..n]);
                    if !text.is_empty() && tx.send(Message::Output(stream, text)).is_err() {
                        return;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        let rest = decoder.finish();
        if !rest.is_empty() {
            let _ = tx.send(Message::Output(stream, rest));
        }
        let _ = tx.send(Message::Closed);
    });
}

/// Notify the channel when the child exits, without reaping it, so that its
/// pid stays reserved while the supervisor may still want to signal it.
#[cfg(unix)]
fn watch_exit(child: &Child, tx: mpsc::Sender<Message>) {
    let pid = child.id() as libc::id_t;
    thread::spawn(move || {
        loop {
            // SAFETY: `info` is a valid, writable siginfo_t and `waitid` with
            // WNOWAIT only inspects the child's state.
            let result = unsafe {
                let mut info: libc::siginfo_t = std::mem::zeroed();
                libc::waitid(libc::P_PID, pid, &mut info, libc::WEXITED | libc::WNOWAIT)
            };
            if result == 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                break;
            }
        }
        let _ = tx.send(Message::Exited);
    });
}

#[cfg(not(unix))]
fn watch_exit(_child: &Child, _tx: mpsc::Sender<Message>) {}

/// Whether the child has exited, without reaping it.
#[cfg(unix)]
fn poll_exited(child: &mut Child) -> bool {
    // SAFETY: as in `watch_exit`; WNOHANG makes the call return at once.
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        let flags = libc::WEXITED | libc::WNOWAIT | libc::WNOHANG;
        libc::waitid(libc::P_PID, child.id() as libc::id_t, &mut info, flags) != 0 || info.si_pid() != 0
    }
}

#[cfg(not(unix))]
fn poll_exited(child: &mut Child) -> bool {
    !matches!(child.try_wait(), Ok(None))
}

/// Ask the child to stop; `force` kills it. `own_group` says the child
/// leads a process group of its own, which is then signalled as a whole.
#[cfg(unix)]
fn signal(child: &mut Child, own_group: bool, force: bool) {
    let pid = child.id() as libc::pid_t;
    match (own_group, force) {
        // The child shares jig's process group, and so does everything it
        // has started: stop all of it where that is jig's to do.
        (false, false) => interrupt::terminate_in_shared_group(pid),
        (_, _) => {
            let target = if own_group { -pid } else { pid };
            let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
            // SAFETY: plain syscall; the pid is ours and not yet reaped.
            unsafe {
                libc::kill(target, signal);
            }
        }
    }
}

#[cfg(not(unix))]
fn signal(child: &mut Child, _group: bool, _force: bool) {
    let _ = child.kill();
}

/// Incremental lossy UTF-8 decoding that never splits a character: an
/// incomplete sequence at the end of a chunk is held back for the next one.
#[derive(Default)]
struct Utf8Decoder {
    pending: Vec<u8>,
}

impl Utf8Decoder {
    fn push(&mut self, bytes: &[u8]) -> String {
        let joined;
        let mut rest = if self.pending.is_empty() {
            bytes
        } else {
            self.pending.extend_from_slice(bytes);
            joined = std::mem::take(&mut self.pending);
            &joined[..]
        };
        let mut out = String::with_capacity(rest.len());
        loop {
            match std::str::from_utf8(rest) {
                Ok(text) => {
                    out.push_str(text);
                    return out;
                }
                Err(e) => {
                    let (valid, after) = rest.split_at(e.valid_up_to());
                    out.push_str(&String::from_utf8_lossy(valid));
                    match e.error_len() {
                        Some(len) => {
                            out.push(char::REPLACEMENT_CHARACTER);
                            rest = &after[len..];
                        }
                        None => {
                            self.pending = after.to_vec();
                            return out;
                        }
                    }
                }
            }
        }
    }

    fn finish(&mut self) -> String {
        String::from_utf8_lossy(&std::mem::take(&mut self.pending)).into_owned()
    }
}

/// Where `#!` scripts are written, in order of preference: a directory of
/// the user's own under `$XDG_RUNTIME_DIR`, then the system's directory for
/// temporary files.
#[cfg(unix)]
pub(crate) fn script_dirs() -> Vec<std::path::PathBuf> {
    let mut dirs = Vec::with_capacity(2);
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty());
    if let Some(private) = runtime.and_then(|base| private_dir(Path::new(&base))) {
        dirs.push(private);
    }
    dirs.push(std::env::temp_dir());
    dirs
}

/// `base/jig` as a directory that only the current user can use: created
/// with mode 0700 if need be, and refused unless it is a real directory
/// (not a link to one) owned by the user and closed to everyone else.
#[cfg(unix)]
pub(crate) fn private_dir(base: &Path) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    if !base.is_absolute() {
        return None;
    }
    let dir = base.join("jig");
    match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(_) => return None,
    }
    let metadata = std::fs::symlink_metadata(&dir).ok()?;
    // SAFETY: `geteuid` has no preconditions and cannot fail.
    let user = unsafe { libc::geteuid() };
    if !metadata.is_dir() || metadata.uid() != user {
        return None;
    }
    if metadata.mode() & 0o077 != 0 {
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).ok()?;
    }
    Some(dir)
}

/// Remove script files left in `dir` by jig processes that no longer exist
/// (killed before they could clean up). Only the user's own files go.
#[cfg(unix)]
pub(crate) fn remove_stale_scripts(dir: &Path) {
    use std::os::unix::fs::MetadataExt;
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    // SAFETY: `geteuid` has no preconditions and cannot fail.
    let user = unsafe { libc::geteuid() };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|name| name.strip_prefix("jig-"))
            .and_then(|rest| rest.split('-').next())
            .and_then(|pid| pid.parse::<libc::pid_t>().ok())
            .filter(|pid| *pid > 0)
        else {
            continue;
        };
        // SAFETY: signal 0 only asks whether the process exists.
        let gone = unsafe { libc::kill(pid, 0) } != 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
        if gone
            && std::fs::symlink_metadata(entry.path())
                .is_ok_and(|metadata| metadata.is_file() && metadata.uid() == user)
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// A `#!` script written to a temporary file of the user's own, removed on drop.
#[cfg(unix)]
struct TempScript {
    path: std::path::PathBuf,
}

#[cfg(unix)]
impl TempScript {
    fn create(text: &str, dir: &Path) -> io::Result<TempScript> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};
        static COUNTER: AtomicU32 = AtomicU32::new(0);

        remove_stale_scripts(dir);
        loop {
            let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!("jig-{}-{unique}-{nanos:08x}", std::process::id()));
            let mut file = match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o700).open(&path) {
                Ok(file) => file,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            };
            // From here on the guard removes the file, also if writing fails.
            let temp = TempScript { path };
            file.write_all(text.as_bytes())?;
            if !text.ends_with('\n') {
                file.write_all(b"\n")?;
            }
            return Ok(temp);
        }
    }
}

#[cfg(unix)]
impl Drop for TempScript {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}
