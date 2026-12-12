//! Expression evaluation (DESIGN.md 1.6).

use crate::dotenv;
use crate::exec::{self, StdioMode};
use crate::quote;
use crate::render::{self, Place, Variables, unusable};
use crate::suggest;
use jig_model::ast::{BinaryOp, Expr, ExprKind, StrPart, UnaryOp, Variable};
use jig_model::{CancelToken, Diagnostic, SourceMap, Span, Value};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

/// An evaluation failure, pointing at the expression that caused it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct EvalError {
    pub message: String,
    pub span: Option<Span>,
    pub help: Option<String>,
    /// The expression is not a constant: it needs something that is only
    /// available (or only allowed to happen) while running.
    pub not_const: bool,
    /// A variable reference cycle (reported separately at load time).
    pub cycle: bool,
    /// The chain of variable definitions is too long to evaluate.
    pub too_deep: bool,
    /// Short text for the span when shown as a labelled diagnostic.
    pub label: &'static str,
}

impl EvalError {
    pub(crate) fn new(message: impl Into<String>, span: Span) -> Self {
        EvalError {
            message: message.into(),
            span: Some(span),
            help: None,
            not_const: false,
            cycle: false,
            too_deep: false,
            label: "",
        }
    }

    fn with_help(mut self, help: Option<String>) -> Self {
        self.help = help;
        self
    }

    fn with_label(mut self, label: &'static str) -> Self {
        self.label = label;
        self
    }

    /// The same problem as a load-time diagnostic.
    pub(crate) fn into_diagnostic(self) -> Diagnostic {
        let mut diagnostic = Diagnostic::error(self.message);
        if let Some(span) = self.span {
            diagnostic = diagnostic.with_label(span, self.label);
        }
        if let Some(help) = self.help {
            diagnostic = diagnostic.with_help(help);
        }
        diagnostic
    }

    /// `path:line:col: message`, with the path shown relative to `base` when
    /// it lies inside it, followed by a `help:` line when there is one.
    pub(crate) fn render(&self, sources: &SourceMap, base: &Path) -> String {
        let mut out = String::new();
        if let Some(span) = self.span {
            out.push_str(&location(sources, base, span));
            out.push_str(": ");
        }
        out.push_str(&self.message);
        if let Some(help) = &self.help {
            out.push_str("\nhelp: ");
            out.push_str(help);
        }
        out
    }

    fn not_const(what: &str, span: Span) -> Self {
        EvalError { not_const: true, ..EvalError::new(format!("{what} is not a constant"), span) }
    }
}

/// `path:line:col` of the start of `span`.
pub(crate) fn location(sources: &SourceMap, base: &Path, span: Span) -> String {
    let file = sources.get(span.file);
    let (line, column) = file.line_col(span.start as usize);
    let path = file.path().strip_prefix(base).unwrap_or(file.path());
    format!("{}:{line}:{column}", path.display())
}

type Result<T> = std::result::Result<T, EvalError>;

/// Facts shared by every module of a project.
pub(crate) struct Globals {
    pub jigfile: PathBuf,
    pub jigfile_dir: PathBuf,
    /// `None` while evaluating constants at load time: backticks, the
    /// environment and the filesystem are then off limits.
    pub runtime: Option<Runtime>,
}

/// What is known only while running.
pub(crate) struct Runtime {
    pub invocation_dir: PathBuf,
    pub stdio: StdioMode,
    pub cancel: CancelToken,
}

/// Where a module's dotenv values come from.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DotenvSpec {
    pub path: PathBuf,
    /// False for `set dotenv` / `set dotenv := true`: a missing file is fine.
    pub required: bool,
}

/// How many variables may be defined in terms of one another, so that
/// evaluation cannot exhaust the stack.
const MAX_VARIABLE_DEPTH: usize = 100;

enum VarState {
    Evaluating,
    /// The value, and whether it depends on the platform (see `platform`).
    Done(Value, bool),
    Failed(EvalError),
}

/// One module during one run: its settings, its variables and their
/// memoised values.
pub(crate) struct ModuleScope<'a> {
    pub globals: &'a Globals,
    pub dir: &'a Path,
    pub shell: &'a [String],
    pub variables: &'a [Variable],
    pub dotenv: Option<&'a DotenvSpec>,
    /// Where each variable is in `variables`, by name.
    index: HashMap<&'a str, usize>,
    values: RefCell<HashMap<String, VarState>>,
    evaluating: RefCell<Vec<String>>,
    /// Set when an evaluation used `os()`, `arch()` or `num_cpus()`: the
    /// result is constant here but may differ on another machine.
    platform: Cell<bool>,
    dotenv_values: OnceCell<std::result::Result<Vec<(String, String)>, String>>,
}

impl<'a> ModuleScope<'a> {
    pub(crate) fn new(
        globals: &'a Globals,
        dir: &'a Path,
        shell: &'a [String],
        variables: &'a [Variable],
        dotenv: Option<&'a DotenvSpec>,
    ) -> Self {
        let mut index = HashMap::with_capacity(variables.len());
        for (position, variable) in variables.iter().enumerate() {
            index.entry(variable.name.node.as_str()).or_insert(position);
        }
        ModuleScope {
            globals,
            dir,
            shell,
            variables,
            dotenv,
            index,
            values: RefCell::new(HashMap::new()),
            evaluating: RefCell::new(Vec::new()),
            platform: Cell::new(false),
            dotenv_values: OnceCell::new(),
        }
    }

    /// The module's dotenv values, loaded on first use.
    pub(crate) fn dotenv_values(&self) -> std::result::Result<&[(String, String)], String> {
        let loaded = self.dotenv_values.get_or_init(|| {
            let Some(spec) = self.dotenv else { return Ok(Vec::new()) };
            match std::fs::read_to_string(&spec.path) {
                Ok(text) => dotenv::parse(&text).map_err(|e| format!("{}: {e}", spec.path.display())),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && !spec.required => Ok(Vec::new()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    Err(format!("dotenv file `{}` does not exist", spec.path.display()))
                }
                Err(e) => Err(format!("could not read dotenv file `{}`: {e}", spec.path.display())),
            }
        });
        match loaded {
            Ok(values) => Ok(values),
            Err(message) => Err(message.clone()),
        }
    }

    /// Dotenv values that the process environment does not already define.
    pub(crate) fn dotenv_additions(&self) -> std::result::Result<Vec<(String, String)>, String> {
        Ok(self
            .dotenv_values()?
            .iter()
            .filter(|(name, _)| std::env::var_os(name).is_none())
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect())
    }

    /// Clear the platform-dependence flag, returning what it was.
    pub(crate) fn take_platform_dependent(&self) -> bool {
        self.platform.replace(false)
    }

    /// The value of a module variable, evaluated at most once.
    pub(crate) fn variable(&self, name: &str, span: Span) -> Option<Result<Value>> {
        let definition = &self.variables[*self.index.get(name)?];
        match self.values.borrow().get(name) {
            Some(VarState::Done(value, platform)) => {
                if *platform {
                    self.platform.set(true);
                }
                return Some(Ok(value.clone()));
            }
            Some(VarState::Failed(error)) => return Some(Err(error.clone())),
            Some(VarState::Evaluating) => {
                let stack = self.evaluating.borrow();
                let start = stack.iter().position(|n| n == name).unwrap_or(0);
                let mut chain: Vec<String> = stack[start..].iter().map(|n| format!("`{n}`")).collect();
                chain.push(format!("`{name}`"));
                let message = if chain.len() == 2 {
                    format!("variable `{name}` refers to itself")
                } else {
                    format!("variable `{name}` depends on itself: {}", chain.join(" -> "))
                };
                return Some(Err(EvalError { cycle: true, ..EvalError::new(message, span).with_label("refers back") }));
            }
            None => {}
        }
        if self.evaluating.borrow().len() >= MAX_VARIABLE_DEPTH {
            let message = format!("variable `{name}` is defined through too many other variables");
            let help = format!("at most {MAX_VARIABLE_DEPTH} variables may build on one another");
            let error = EvalError::new(message, span).with_help(Some(help)).with_label("too deep");
            return Some(Err(EvalError { too_deep: true, ..error }));
        }
        self.values.borrow_mut().insert(name.to_string(), VarState::Evaluating);
        self.evaluating.borrow_mut().push(name.to_string());
        let outer = self.platform.replace(false);
        let result = eval(&definition.value, &Scope { module: self, locals: &[] });
        let platform = self.platform.get();
        self.platform.set(outer || platform);
        self.evaluating.borrow_mut().pop();
        let state = match &result {
            Ok(value) => VarState::Done(value.clone(), platform),
            Err(error) => VarState::Failed(error.clone()),
        };
        self.values.borrow_mut().insert(name.to_string(), state);
        Some(result)
    }
}

/// A recipe parameter visible to an expression.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Local {
    pub name: String,
    /// `None` when the value is not known (constant evaluation).
    pub value: Option<Value>,
    pub secret: bool,
    /// Declared as `--name`, so `{{--name}}` may forward it.
    pub option: bool,
    /// A flag that also accepts `--no-name`, which is how `false` is forwarded.
    pub negatable: bool,
}

/// What an expression can see: parameters first, then module variables.
pub(crate) struct Scope<'a> {
    pub module: &'a ModuleScope<'a>,
    pub locals: &'a [Local],
}

impl Scope<'_> {
    pub(crate) fn local(&self, name: &str) -> Option<&Local> {
        self.locals.iter().rev().find(|l| l.name == name)
    }
}

/// A built-in function's name and accepted argument counts.
pub(crate) struct Builtin {
    pub name: &'static str,
    pub min: usize,
    /// `None`: any number from `min` up.
    pub max: Option<usize>,
}

pub(crate) const BUILTINS: &[Builtin] = &[
    Builtin { name: "env", min: 1, max: Some(2) },
    Builtin { name: "os", min: 0, max: Some(0) },
    Builtin { name: "arch", min: 0, max: Some(0) },
    Builtin { name: "num_cpus", min: 0, max: Some(0) },
    Builtin { name: "jigfile", min: 0, max: Some(0) },
    Builtin { name: "jigfile_dir", min: 0, max: Some(0) },
    Builtin { name: "module_dir", min: 0, max: Some(0) },
    Builtin { name: "invocation_dir", min: 0, max: Some(0) },
    Builtin { name: "join", min: 2, max: None },
    Builtin { name: "parent_dir", min: 1, max: Some(1) },
    Builtin { name: "file_name", min: 1, max: Some(1) },
    Builtin { name: "file_stem", min: 1, max: Some(1) },
    Builtin { name: "extension", min: 1, max: Some(1) },
    Builtin { name: "absolute_path", min: 1, max: Some(1) },
    Builtin { name: "path_exists", min: 1, max: Some(1) },
    Builtin { name: "trim", min: 1, max: Some(1) },
    Builtin { name: "uppercase", min: 1, max: Some(1) },
    Builtin { name: "lowercase", min: 1, max: Some(1) },
    Builtin { name: "replace", min: 3, max: Some(3) },
    Builtin { name: "quote", min: 1, max: Some(1) },
    Builtin { name: "lines", min: 1, max: Some(1) },
    Builtin { name: "split", min: 2, max: Some(2) },
    Builtin { name: "join_list", min: 2, max: Some(2) },
    Builtin { name: "len", min: 1, max: Some(1) },
    Builtin { name: "error", min: 1, max: Some(1) },
];

pub(crate) fn builtin(name: &str) -> Option<&'static Builtin> {
    BUILTINS.iter().find(|b| b.name == name)
}

/// The error for calling an unknown function.
pub(crate) fn unknown_function(name: &str, span: Span) -> EvalError {
    EvalError::new(format!("unknown function `{name}`"), span)
        .with_help(suggest::did_you_mean(name, BUILTINS.iter().map(|b| b.name)))
        .with_label("no such function")
}

/// The error for calling `builtin` with `given` arguments, if that is wrong.
pub(crate) fn arity_error(builtin: &Builtin, given: usize, span: Span) -> Option<EvalError> {
    if given >= builtin.min && builtin.max.is_none_or(|max| given <= max) {
        return None;
    }
    let plural = |n: usize| if n == 1 { "argument" } else { "arguments" };
    let expected = match (builtin.min, builtin.max) {
        (min, Some(max)) if min == max => format!("{min} {}", plural(min)),
        (min, Some(max)) => format!("{min} to {max} arguments"),
        (min, None) => format!("at least {min} {}", plural(min)),
    };
    let were = if given == 1 { "was" } else { "were" };
    Some(
        EvalError::new(format!("`{}` takes {expected}, but {given} {were} given", builtin.name), span)
            .with_label("wrong number of arguments"),
    )
}

/// The error for a name that is neither a parameter nor a variable.
pub(crate) fn unknown_name<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>, span: Span) -> EvalError {
    let help = if builtin(name).is_some() {
        Some(format!("`{name}` is a function: call it as `{name}()`"))
    } else {
        suggest::did_you_mean(name, candidates)
    };
    EvalError::new(format!("unknown variable `{name}`"), span).with_help(help).with_label("not found")
}

pub(crate) fn secret_error(name: &str, span: Span) -> EvalError {
    EvalError::new(format!("secret parameter `{name}` cannot be used in an expression"), span)
        .with_help(Some(format!(
            "a secret is only available to the script, as the environment variable `${}`",
            name.replace('-', "_")
        )))
        .with_label("secret used here")
}

/// Evaluate an expression.
pub(crate) fn eval(expr: &Expr, scope: &Scope<'_>) -> Result<Value> {
    match &expr.kind {
        ExprKind::Str(parts) => {
            let mut out = String::new();
            for part in parts {
                match part {
                    StrPart::Lit(text) => out.push_str(text),
                    StrPart::Interp(inner) => out.push_str(&eval(inner, scope)?.to_string()),
                }
            }
            Ok(Value::Str(out))
        }
        ExprKind::Int(n) => Ok(Value::Int(*n)),
        ExprKind::Float(x) => Ok(Value::Float(*x)),
        ExprKind::Bool(b) => Ok(Value::Bool(*b)),
        ExprKind::List(items) => Ok(Value::List(items.iter().map(|e| eval(e, scope)).collect::<Result<_>>()?)),
        ExprKind::Var(name) => lookup(name, expr.span, scope),
        ExprKind::Call { name, args } => call(&name.node, name.span, args, expr.span, scope),
        ExprKind::Backtick(parts) => backtick(parts, expr.span, scope),
        ExprKind::Unary { op: UnaryOp::Not, expr: inner } => Ok(Value::Bool(!boolean(inner, "`!`", scope)?)),
        ExprKind::Binary { op, lhs, rhs } => binary(*op, lhs, rhs, expr.span, scope),
        ExprKind::If { cond, then, otherwise } => {
            if boolean(cond, "an `if` condition", scope)? {
                eval(then, scope)
            } else {
                eval(otherwise, scope)
            }
        }
        ExprKind::Paren(inner) => eval(inner, scope),
    }
}

fn lookup(name: &str, span: Span, scope: &Scope<'_>) -> Result<Value> {
    if let Some(local) = scope.local(name) {
        if local.secret {
            return Err(secret_error(name, span));
        }
        return local.value.clone().ok_or_else(|| EvalError::not_const(&format!("parameter `{name}`"), span));
    }
    if let Some(result) = scope.module.variable(name, span) {
        return result;
    }
    let locals = scope.locals.iter().filter(|l| !l.secret).map(|l| l.name.as_str());
    let variables = scope.module.variables.iter().map(|v| v.name.node.as_str());
    Err(unknown_name(name, locals.chain(variables), span))
}

fn boolean(expr: &Expr, what: &str, scope: &Scope<'_>) -> Result<bool> {
    match eval(expr, scope)? {
        Value::Bool(b) => Ok(b),
        other => Err(EvalError::new(format!("{what} needs a boolean, got {}", other.describe()), expr.span)),
    }
}

fn binary(op: BinaryOp, lhs: &Expr, rhs: &Expr, span: Span, scope: &Scope<'_>) -> Result<Value> {
    match op {
        BinaryOp::And => Ok(Value::Bool(boolean(lhs, "`&&`", scope)? && boolean(rhs, "`&&`", scope)?)),
        BinaryOp::Or => Ok(Value::Bool(boolean(lhs, "`||`", scope)? || boolean(rhs, "`||`", scope)?)),
        BinaryOp::Eq => Ok(Value::Bool(values_equal(&eval(lhs, scope)?, &eval(rhs, scope)?))),
        BinaryOp::Ne => Ok(Value::Bool(!values_equal(&eval(lhs, scope)?, &eval(rhs, scope)?))),
        BinaryOp::Add => match (eval(lhs, scope)?, eval(rhs, scope)?) {
            (Value::Int(a), Value::Int(b)) => {
                a.checked_add(b).map(Value::Int).ok_or_else(|| EvalError::new("integer overflow in `+`", span))
            }
            (Value::Int(a), Value::Float(b)) => Ok(Value::Float(a as f64 + b)),
            (Value::Float(a), Value::Int(b)) => Ok(Value::Float(a + b as f64)),
            (Value::Float(a), Value::Float(b)) => Ok(Value::Float(a + b)),
            (Value::List(mut a), Value::List(b)) => {
                a.extend(b);
                Ok(Value::List(a))
            }
            (a, b) => Ok(Value::Str(format!("{a}{b}"))),
        },
        BinaryOp::Join => {
            let a = path_text(&eval(lhs, scope)?, "`/`", lhs.span)?;
            let b = path_text(&eval(rhs, scope)?, "`/`", rhs.span)?;
            Ok(Value::Str(join_paths(&a, &b)))
        }
    }
}

fn values_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Int(i), Value::Float(x)) | (Value::Float(x), Value::Int(i)) => *i as f64 == *x,
        (Value::List(a), Value::List(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| values_equal(a, b)),
        _ => a == b,
    }
}

/// Join two paths with exactly one `/`. An empty side yields the other.
fn join_paths(a: &str, b: &str) -> String {
    if a.is_empty() {
        return b.to_string();
    }
    if b.is_empty() {
        return a.to_string();
    }
    format!("{}/{}", a.trim_end_matches('/'), b.trim_start_matches('/'))
}

/// The text of a scalar; lists are rejected.
fn text(value: &Value, what: &str, span: Span) -> Result<String> {
    match value {
        Value::List(_) => Err(EvalError::new(format!("{what} needs a string, got a list"), span)),
        scalar => Ok(scalar.to_string()),
    }
}

fn path_text(value: &Value, what: &str, span: Span) -> Result<String> {
    match value {
        Value::List(_) => Err(EvalError::new(format!("{what} needs a path, got a list"), span)),
        scalar => Ok(scalar.to_string()),
    }
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Make `path` absolute against `base` and resolve `.` and `..` lexically.
pub(crate) fn absolute(base: &Path, path: &Path) -> PathBuf {
    let joined = if path.is_absolute() { path.to_path_buf() } else { base.join(path) };
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn call(name: &str, name_span: Span, args: &[Expr], span: Span, scope: &Scope<'_>) -> Result<Value> {
    let Some(function) = builtin(name) else {
        return Err(unknown_function(name, name_span));
    };
    if let Some(error) = arity_error(function, args.len(), span) {
        return Err(error);
    }
    let module = scope.module;
    let globals = module.globals;
    let what = format!("`{name}`");
    // Evaluates argument `i` as text.
    let arg = |i: usize| -> Result<String> { text(&eval(&args[i], scope)?, &what, args[i].span) };
    let runtime = || globals.runtime.as_ref().ok_or_else(|| EvalError::not_const(&format!("`{name}()`"), span));
    let string = |s: String| Ok(Value::Str(s));
    match name {
        "env" => {
            runtime()?;
            let variable = arg(0)?;
            if let Some(value) = std::env::var_os(&variable) {
                return string(value.to_string_lossy().into_owned());
            }
            let dotenv = module.dotenv_values().map_err(|message| EvalError::new(message, span))?;
            if let Some((_, value)) = dotenv.iter().rev().find(|(n, _)| *n == variable) {
                return string(value.clone());
            }
            match args.get(1) {
                // The fallback is evaluated only when it is needed.
                Some(fallback) => eval(fallback, scope),
                None => Err(EvalError::new(format!("environment variable `{variable}` is not set"), span)
                    .with_help(Some(format!("set it, or give a fallback: `env(\"{variable}\", \"...\")`")))),
            }
        }
        "os" => {
            module.platform.set(true);
            string(std::env::consts::OS.to_string())
        }
        "arch" => {
            module.platform.set(true);
            string(std::env::consts::ARCH.to_string())
        }
        "num_cpus" => {
            module.platform.set(true);
            Ok(Value::Int(std::thread::available_parallelism().map_or(1, |n| n.get() as i64)))
        }
        "jigfile" => string(path_string(&globals.jigfile)),
        "jigfile_dir" => string(path_string(&globals.jigfile_dir)),
        "module_dir" => string(path_string(module.dir)),
        "invocation_dir" => string(path_string(&runtime()?.invocation_dir)),
        "join" => {
            let mut joined = path_text(&eval(&args[0], scope)?, &what, args[0].span)?;
            for part in &args[1..] {
                joined = join_paths(&joined, &path_text(&eval(part, scope)?, &what, part.span)?);
            }
            string(joined)
        }
        "parent_dir" => {
            let path = arg(0)?;
            let trimmed = if path.len() > 1 { path.trim_end_matches('/') } else { &path };
            string(match trimmed.rfind('/') {
                None => ".".to_string(),
                Some(0) => "/".to_string(),
                Some(at) => trimmed[..at].trim_end_matches('/').to_string(),
            })
        }
        "file_name" => {
            string(Path::new(&arg(0)?).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default())
        }
        "file_stem" => {
            string(Path::new(&arg(0)?).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default())
        }
        "extension" => {
            string(Path::new(&arg(0)?).extension().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default())
        }
        "absolute_path" => {
            runtime()?;
            string(path_string(&absolute(module.dir, Path::new(&arg(0)?))))
        }
        "path_exists" => {
            runtime()?;
            Ok(Value::Bool(module.dir.join(arg(0)?).exists()))
        }
        "trim" => string(arg(0)?.trim().to_string()),
        "uppercase" => string(arg(0)?.to_uppercase()),
        "lowercase" => string(arg(0)?.to_lowercase()),
        "replace" => {
            let (subject, from, to) = (arg(0)?, arg(1)?, arg(2)?);
            if from.is_empty() {
                return Err(EvalError::new("`replace` needs a non-empty text to search for", args[1].span));
            }
            string(subject.replace(&from, &to))
        }
        "quote" => string(quote::quote_value_always(&eval(&args[0], scope)?)),
        "lines" => Ok(Value::List(arg(0)?.lines().map(Value::from).collect())),
        "split" => {
            let (subject, separator) = (arg(0)?, arg(1)?);
            if separator.is_empty() {
                return Err(EvalError::new("`split` needs a non-empty separator", args[1].span));
            }
            if subject.is_empty() {
                return Ok(Value::List(Vec::new()));
            }
            Ok(Value::List(subject.split(separator.as_str()).map(Value::from).collect()))
        }
        "join_list" => {
            let separator = arg(1)?;
            match eval(&args[0], scope)? {
                Value::List(items) => {
                    string(items.iter().map(ToString::to_string).collect::<Vec<_>>().join(&separator))
                }
                other => {
                    Err(EvalError::new(format!("`join_list` needs a list, got {}", other.describe()), args[0].span))
                }
            }
        }
        "len" => match eval(&args[0], scope)? {
            Value::List(items) => Ok(Value::Int(items.len() as i64)),
            Value::Str(s) => Ok(Value::Int(s.chars().count() as i64)),
            other => {
                Err(EvalError::new(format!("`len` needs a string or a list, got {}", other.describe()), args[0].span))
            }
        },
        "error" => {
            runtime()?;
            Err(EvalError::new(arg(0)?, span))
        }
        _ => Err(unknown_function(name, name_span)),
    }
}

fn backtick(parts: &[StrPart], span: Span, scope: &Scope<'_>) -> Result<Value> {
    let module = scope.module;
    let Some(runtime) = &module.globals.runtime else {
        return Err(EvalError::not_const("a backtick command", span));
    };
    // As in a recipe's script, a value is not written into the command:
    // the command refers to a variable that holds it.
    let mut places = render::backtick_places(parts, module.shell).into_iter();
    let mut variables = Variables::default();
    let mut command = String::new();
    for part in parts {
        match part {
            StrPart::Lit(text) => command.push_str(text),
            StrPart::Interp(inner) => match places.next() {
                Some(Place::Reference(context)) => {
                    let value = eval(inner, scope)?;
                    command.push_str(&render::reference(&mut variables, inner, &value, context, inner.span)?);
                }
                Some(Place::Integer { number, .. }) => {
                    let value = eval(inner, scope)?;
                    command.push_str(&render::integer_reference(&mut variables, inner, &value, number, inner.span)?);
                }
                // Loading the project has already reported these.
                Some(refused) => {
                    return Err(refused.refusal("{{...}}", inner.span, Some(false)).unwrap_or_else(unusable));
                }
                None => return Err(EvalError::new("an interpolation without a place", inner.span)),
            },
        }
    }
    let mut env = module.dotenv_additions().map_err(|message| EvalError::new(message, span))?;
    let (values, spans) = variables.finish();
    let first = env.len();
    env.extend(values.into_iter().map(|variable| (variable.name, variable.value)));
    let script = exec::Script { text: &command, shell: module.shell, cwd: module.dir, env: &env, as_file: false };
    exec::run_backtick(&script, runtime.stdio, &runtime.cancel).map(Value::Str).map_err(|failure| {
        // A value too large to pass: point at the interpolation it is for.
        let culprit = failure.oversized.and_then(|at| at.checked_sub(first)).and_then(|at| spans.get(at));
        match culprit {
            Some(span) => EvalError::new(format!("this value is {}", failure.message), *span),
            None => EvalError::new(format!("backtick {}", failure.message), span),
        }
    })
}
