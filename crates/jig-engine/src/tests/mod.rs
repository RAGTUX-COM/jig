//! Unit tests. Helpers here build syntax trees by hand, so the evaluator and
//! executor are tested independently of the parser.

mod eval;
mod exec;
/// Hostile values and tricky scripts, shared with the integration tests.
#[path = "../../tests/common/hostile.rs"]
mod hostile;
#[cfg(unix)]
mod interrupt;
mod render;
mod robust;

use crate::eval::{DotenvSpec, Globals, Local, ModuleScope, Runtime};
use crate::exec::StdioMode;
use jig_model::ast::{BinaryOp, Expr, ExprKind, StrPart, UnaryOp, Variable};
use jig_model::{CancelToken, FileId, Span, Spanned, Value};
use std::path::PathBuf;

pub(crate) fn span() -> Span {
    Span::new(FileId(0), 0, 0)
}

pub(crate) fn expr(kind: ExprKind) -> Expr {
    Expr { kind, span: span() }
}

/// Give an expression a recognisable span.
pub(crate) fn at(mut e: Expr, start: usize, end: usize) -> Expr {
    e.span = Span::new(FileId(0), start, end);
    e
}

/// A plain string literal.
pub(crate) fn s(text: &str) -> Expr {
    expr(ExprKind::Str(vec![StrPart::Lit(text.to_string())]))
}

pub(crate) fn lit(text: &str) -> StrPart {
    StrPart::Lit(text.to_string())
}

pub(crate) fn interp(e: Expr) -> StrPart {
    StrPart::Interp(e)
}

/// A string literal with interpolations.
pub(crate) fn string(parts: Vec<StrPart>) -> Expr {
    expr(ExprKind::Str(parts))
}

pub(crate) fn int(n: i64) -> Expr {
    expr(ExprKind::Int(n))
}

pub(crate) fn float(x: f64) -> Expr {
    expr(ExprKind::Float(x))
}

pub(crate) fn boolean(b: bool) -> Expr {
    expr(ExprKind::Bool(b))
}

pub(crate) fn list(items: Vec<Expr>) -> Expr {
    expr(ExprKind::List(items))
}

pub(crate) fn var(name: &str) -> Expr {
    expr(ExprKind::Var(name.to_string()))
}

pub(crate) fn call(name: &str, args: Vec<Expr>) -> Expr {
    expr(ExprKind::Call { name: Spanned::new(name.to_string(), span()), args })
}

/// A backtick command without interpolations.
pub(crate) fn tick(command: &str) -> Expr {
    expr(ExprKind::Backtick(vec![lit(command)]))
}

pub(crate) fn tick_parts(parts: Vec<StrPart>) -> Expr {
    expr(ExprKind::Backtick(parts))
}

pub(crate) fn not(e: Expr) -> Expr {
    expr(ExprKind::Unary { op: UnaryOp::Not, expr: Box::new(e) })
}

pub(crate) fn bin(op: BinaryOp, lhs: Expr, rhs: Expr) -> Expr {
    expr(ExprKind::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs) })
}

pub(crate) fn add(lhs: Expr, rhs: Expr) -> Expr {
    bin(BinaryOp::Add, lhs, rhs)
}

pub(crate) fn if_(cond: Expr, then: Expr, otherwise: Expr) -> Expr {
    expr(ExprKind::If { cond: Box::new(cond), then: Box::new(then), otherwise: Box::new(otherwise) })
}

pub(crate) fn paren(e: Expr) -> Expr {
    expr(ExprKind::Paren(Box::new(e)))
}

pub(crate) fn variable(name: &str, value: Expr) -> Variable {
    Variable { doc: None, export: false, name: Spanned::new(name.to_string(), span()), value, span: span() }
}

pub(crate) fn local(name: &str, value: impl Into<Value>) -> Local {
    Local { name: name.to_string(), value: Some(value.into()), secret: false, option: false, negatable: false }
}

pub(crate) fn option(name: &str, value: impl Into<Value>) -> Local {
    Local { option: true, ..local(name, value) }
}

/// A flag that also accepts `--no-name`.
pub(crate) fn negatable(name: &str, value: bool) -> Local {
    Local { negatable: true, ..option(name, value) }
}

pub(crate) fn strings(items: &[&str]) -> Value {
    Value::List(items.iter().map(|s| Value::from(*s)).collect())
}

pub(crate) fn have(program: &str) -> bool {
    std::process::Command::new(program)
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok()
}

/// True (after saying so) when there is no `sh` to run scripts with; tests
/// that need one return early.
pub(crate) fn skip_without_sh() -> bool {
    static HAVE_SH: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let have = *HAVE_SH.get_or_init(|| {
        std::process::Command::new("sh").arg("-c").arg("exit 0").status().is_ok_and(|status| status.success())
    });
    if !have {
        eprintln!("sh not available; skipping");
    }
    !have
}

/// The state letter and process group of `pid`, from `/proc/<pid>/stat`
/// (Linux; `None` elsewhere, or when the process is gone).
#[cfg(unix)]
fn proc_stat(pid: libc::pid_t) -> Option<(char, libc::pid_t)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // `pid (name) state ppid pgrp ...`: the name may hold spaces and brackets.
    let mut fields = stat.get(stat.rfind(')')? + 1..)?.split_ascii_whitespace();
    let state = fields.next()?.chars().next()?;
    Some((state, fields.nth(1)?.parse().ok()?))
}

/// Is `pid` still running? A process that has ended but that nobody has
/// waited for (a zombie) is not: in a container whose first process never
/// reaps the orphans it adopts, every killed grandchild stays that way, and
/// signal 0 alone would report it as alive for ever.
#[cfg(unix)]
pub(crate) fn process_runs(pid: libc::pid_t) -> bool {
    // SAFETY: signal 0 only checks for existence.
    unsafe { libc::kill(pid, 0) == 0 && !matches!(proc_stat(pid), Some(('Z', _))) }
}

/// Is anything in the process group `pgid` still running? Zombies do not
/// count, as for [`process_runs`].
#[cfg(unix)]
pub(crate) fn group_runs(pgid: libc::pid_t) -> bool {
    // SAFETY: signal 0 to a group only checks whether it has members.
    if unsafe { libc::kill(-pgid, 0) } != 0 {
        return false;
    }
    let Ok(entries) = std::fs::read_dir("/proc") else { return true };
    let members: Vec<char> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<libc::pid_t>().ok())
        .filter_map(proc_stat)
        .filter(|(_, group)| *group == pgid)
        .map(|(state, _)| state)
        .collect();
    // Without a usable /proc, signal 0 is all there is to go by.
    members.is_empty() || members.iter().any(|state| *state != 'Z')
}

/// Held by every test that runs a script with inherited stdio or looks at
/// signal dispositions: those are process-wide, and such a run changes them.
pub(crate) fn serial_inherit() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// True (after saying so) when this test process leads its process group,
/// as when the test binary is started by hand from a shell. Cancelling a
/// run with inherited stdio then signals that whole group, which would
/// reach the scripts of tests running at the same time. Tests that cancel
/// such a run in this process return early; the helper-process tests in
/// `interrupt.rs` cover the same ground in a group of their own.
#[cfg(unix)]
pub(crate) fn skip_as_group_leader() -> bool {
    // SAFETY: asks for this process's own ids.
    let leader = unsafe { libc::getpgrp() == libc::getpid() };
    if leader {
        eprintln!("this process leads its process group; skipping");
    }
    leader
}

/// A module in a temporary directory, to evaluate expressions against.
pub(crate) struct Fixture {
    // Held so the directory outlives the fixture's users.
    _dir: tempfile::TempDir,
    pub globals: Globals,
    pub shell: Vec<String>,
    pub variables: Vec<Variable>,
    pub dotenv: Option<DotenvSpec>,
}

impl Fixture {
    pub(crate) fn new() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        // Resolve symlinks so `pwd` output compares equal on every platform.
        let root = dir.path().canonicalize().unwrap();
        let invocation_dir = root.join("invoked-from");
        std::fs::create_dir(&invocation_dir).unwrap();
        let globals = Globals {
            jigfile: root.join("jigfile"),
            jigfile_dir: root.clone(),
            runtime: Some(Runtime { invocation_dir, stdio: StdioMode::Capture, cancel: CancelToken::new() }),
        };
        Fixture {
            _dir: dir,
            globals,
            shell: vec!["sh".into(), "-eu".into(), "-c".into()],
            variables: Vec::new(),
            dotenv: None,
        }
    }

    /// A fixture for constant evaluation: nothing from the outside world.
    pub(crate) fn constant() -> Fixture {
        let mut fixture = Fixture::new();
        fixture.globals.runtime = None;
        fixture
    }

    pub(crate) fn with_variables(mut self, variables: Vec<Variable>) -> Fixture {
        self.variables = variables;
        self
    }

    pub(crate) fn root(&self) -> PathBuf {
        self.globals.jigfile_dir.clone()
    }

    pub(crate) fn module(&self) -> ModuleScope<'_> {
        ModuleScope::new(&self.globals, &self.globals.jigfile_dir, &self.shell, &self.variables, self.dotenv.as_ref())
    }
}
