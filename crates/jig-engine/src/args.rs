//! Checking argument values against a recipe's parameters.
//!
//! The same checks serve two callers: [`check_arguments`], which a frontend
//! runs up front to report bad input as a usage error, and the runner, which
//! is the authority and checks every value again as it binds it.

use crate::check::check_argument;
use crate::eval::{EvalError, ModuleScope, Scope, eval};
use crate::project::{Param, Project, Recipe, RunOptions};
use crate::suggest;
use jig_model::ast::Expr;
use jig_model::{Invocation, PathKind, Type, Value};
use std::path::Path;

/// A supplied argument that a recipe cannot accept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArgumentError {
    /// The parameter's name as supplied, without leading dashes.
    pub param: String,
    /// The reason alone, e.g. "`qa` is not one of the allowed values".
    pub message: String,
    /// A suggestion, e.g. "did you mean `prod`?" or "expected one of dev, prod".
    pub help: Option<String>,
}

/// Why a value is not acceptable. The message is the reason alone.
pub(crate) struct Problem {
    pub message: String,
    pub help: Option<String>,
}

impl Problem {
    fn new(message: impl Into<String>) -> Problem {
        Problem { message: message.into(), help: None }
    }

    fn with_help(mut self, help: impl Into<String>) -> Problem {
        self.help = Some(help.into());
        self
    }
}

/// The values of a `choices(expr)` type: a list's items or a string's lines.
pub(crate) fn allowed_values(expr: &Expr, scope: &ModuleScope<'_>) -> Result<Vec<String>, EvalError> {
    match eval(expr, &Scope { module: scope, locals: &[] })? {
        Value::List(items) => Ok(items.iter().map(ToString::to_string).collect()),
        Value::Str(text) => Ok(text.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect()),
        other => Err(EvalError::new(
            format!("`choices(...)` needs a list or a string of lines, got {}", other.describe()),
            expr.span,
        )),
    }
}

/// A name that is not a parameter of `recipe`.
pub(crate) fn unknown_parameter(recipe: &Recipe, name: &str) -> Problem {
    Problem {
        message: format!("recipe `{}` has no parameter `{name}`", recipe.name),
        help: suggest::did_you_mean(name, recipe.params.iter().map(|p| p.name.as_str())),
    }
}

/// The value of a parameter from everything supplied for it: the last one
/// for a scalar; for a list every value, with lists spliced in.
pub(crate) fn combine<'a>(param: &Param, values: impl IntoIterator<Item = &'a Value>) -> Option<Value> {
    let mut values = values.into_iter().peekable();
    values.peek()?;
    if !param.ty.is_list() {
        return values.last().cloned();
    }
    let mut items = Vec::new();
    for value in values {
        match value {
            Value::List(list) => items.extend(list.iter().cloned()),
            scalar => items.push(scalar.clone()),
        }
    }
    Some(Value::List(items))
}

/// Check a supplied value against the parameter's type (the pure part) and
/// return it in the type's canonical form.
pub(crate) fn check_type(param: &Param, value: &Value) -> Result<Value, Problem> {
    let checked = check_argument(&param.ty, value).map_err(|reason| {
        // A reason may quote the value, which a secret's must never be.
        Problem::new(if param.ty.is_secret() { "not a valid secret value".to_string() } else { reason })
    })?;
    if param.required && matches!(&checked, Value::List(items) if items.is_empty()) {
        return Err(Problem::new("at least one value is needed"));
    }
    Ok(checked)
}

/// Check one path against what the parameter requires of the filesystem.
/// `text` is taken relative to `base`. An empty path is only acceptable as
/// a default, where it means that no path was given.
pub(crate) fn check_path(must: PathKind, text: &str, base: &Path, is_default: bool) -> Result<(), Problem> {
    let wanted = match must {
        PathKind::Any => return Ok(()),
        PathKind::Exists => "an existing file or directory",
        PathKind::File => "an existing file",
        PathKind::Dir => "an existing directory",
    };
    if text.is_empty() {
        if is_default {
            return Ok(());
        }
        return Err(Problem::new("the path is empty").with_help(format!("give the path of {wanted}")));
    }
    let full = base.join(text);
    let problem = match must {
        _ if !full.exists() => "does not exist",
        PathKind::File if !full.is_file() => "is not a file",
        PathKind::Dir if !full.is_dir() => "is not a directory",
        _ => return Ok(()),
    };
    Err(Problem::new(format!("`{text}` {problem}")))
}

/// Check one value against the evaluated `choices(...)` of its parameter.
pub(crate) fn check_choice(text: &str, allowed: &[String]) -> Result<(), Problem> {
    if allowed.iter().any(|a| a == text) {
        return Ok(());
    }
    let problem = Problem::new(format!("`{text}` is not one of the allowed values"));
    Err(match suggest::did_you_mean(text, allowed.iter().map(String::as_str)) {
        Some(help) => problem.with_help(help),
        None if !allowed.is_empty() && allowed.len() <= 12 => {
            problem.with_help(format!("expected one of {}", allowed.join(", ")))
        }
        None => problem,
    })
}

/// The scalar values in `value`: its items if it is a list, else itself.
pub(crate) fn items(value: &Value) -> &[Value] {
    match value {
        Value::List(items) => items,
        scalar => std::slice::from_ref(scalar),
    }
}

/// Validate the values supplied in `invocation`, and only those: nothing is
/// run except the `choices(...)` expression of a supplied choices parameter,
/// and no default is evaluated. An unknown recipe yields no errors here;
/// running the invocation reports it.
pub(crate) fn check_arguments(project: &Project, invocation: &Invocation, opts: &RunOptions) -> Vec<ArgumentError> {
    let Some((m, r)) = project.resolve(&invocation.recipe) else { return Vec::new() };
    let module = &project.modules[m];
    let recipe = &module.recipes[r];
    let mut errors = Vec::new();
    let mut fail = |param: &str, problem: Problem| {
        errors.push(ArgumentError { param: param.to_string(), message: problem.message, help: problem.help });
    };
    for name in invocation.args.keys() {
        if recipe.params.iter().all(|p| p.name != *name) {
            fail(name, unknown_parameter(recipe, name));
        }
    }
    let globals = project.globals(Some(opts));
    let scope = module.scope(&globals);
    for param in &recipe.params {
        let Some(value) = combine(param, invocation.args.get(&param.name)) else { continue };
        let value = match check_type(param, &value) {
            Ok(value) => value,
            Err(problem) => {
                fail(&param.name, problem);
                continue;
            }
        };
        let problem = match (param.ty.item(), &param.choices) {
            (Type::Path { must }, _) => items(&value)
                .iter()
                .find_map(|item| check_path(*must, &item.to_string(), &opts.invocation_dir, false).err()),
            // If the choices cannot be evaluated, that is not the caller's
            // mistake: the run reports it, with its place in the jigfile.
            (Type::Choices { .. }, Some(expr)) => allowed_values(expr, &scope).ok().and_then(|allowed| {
                items(&value).iter().find_map(|item| check_choice(&item.to_string(), &allowed).err())
            }),
            _ => None,
        };
        if let Some(problem) = problem {
            fail(&param.name, problem);
        }
    }
    errors
}
