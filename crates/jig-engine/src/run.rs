//! Running an invocation (DESIGN.md 1.8).

use crate::args::{self, Problem, allowed_values};
use crate::eval::{self, EvalError, Local, ModuleScope, Scope, eval};
use crate::exec::{Script, try_run_script};
use crate::project::{DepValue, Project, Recipe, RunOptions};
use crate::render::{Rendered, render_body};
use crate::shell;
use crate::suggest;
use jig_model::{ConfirmRequest, EventSink, Invocation, RunEvent, Span, StepId, StepStatus, Type, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub(crate) fn run(
    project: &Project,
    invocation: &Invocation,
    opts: &RunOptions,
    sink: &mut dyn EventSink,
) -> StepStatus {
    let started = Instant::now();
    let globals = project.globals(Some(opts));
    let scopes: Vec<ModuleScope<'_>> = project.modules.iter().map(|m| m.scope(&globals)).collect();
    let mut session =
        Session { project, opts, scopes: &scopes, sink, next_step: 0, done: HashSet::new(), choices: HashMap::new() };
    let status = match session.invoke(invocation) {
        Ok(()) => StepStatus::Success,
        Err(status) => status,
    };
    let duration_ms = started.elapsed().as_millis() as u64;
    session.sink.event(RunEvent::RunFinished { status: status.clone(), duration_ms });
    status
}

pub(crate) fn choices(
    project: &Project,
    recipe: &[String],
    param: &str,
    opts: &RunOptions,
) -> Result<Vec<String>, String> {
    let (m, r) = project.resolve(recipe).ok_or_else(|| format!("unknown recipe `{}`", recipe.join(" ")))?;
    let module = &project.modules[m];
    let recipe = &module.recipes[r];
    let param = recipe
        .params
        .iter()
        .find(|p| p.name == param)
        .ok_or_else(|| format!("recipe `{}` has no parameter `{param}`", recipe.name))?;
    match (param.ty.item(), &param.choices) {
        (Type::Enum { values }, _) => Ok(values.clone()),
        (Type::Bool, _) => Ok(vec!["true".to_string(), "false".to_string()]),
        (Type::Choices { .. }, Some(expr)) => {
            let globals = project.globals(Some(opts));
            let scope = module.scope(&globals);
            allowed_values(expr, &scope).map_err(|e| e.render(&project.sources, &opts.invocation_dir))
        }
        _ => Ok(Vec::new()),
    }
}

/// How deep a chain of dependencies may be, so that running one cannot
/// exhaust the stack.
const MAX_DEPENDENCY_DEPTH: usize = 100;

/// A value for a parameter, from the invocation or from a dependency.
struct Supplied {
    name: String,
    value: Value,
    /// Where a dependency wrote it.
    span: Option<Span>,
}

/// Where the value bound to a parameter came from.
#[derive(Clone, Copy)]
enum Origin {
    /// The invocation: what the user typed, relative to where they typed it.
    User,
    /// A dependency's argument, written at this place in a jigfile.
    Dependency(Option<Span>),
    /// The parameter's default (if it has one to point at).
    Default(Option<Span>),
}

impl Origin {
    /// The place in a jigfile to report a bad value at.
    fn span(self) -> Option<Span> {
        match self {
            Origin::User => None,
            Origin::Dependency(span) | Origin::Default(span) => span,
        }
    }
}

struct Session<'a> {
    project: &'a Project,
    opts: &'a RunOptions,
    /// One per module, holding the variables evaluated so far.
    scopes: &'a [ModuleScope<'a>],
    sink: &'a mut dyn EventSink,
    next_step: u32,
    /// Recipes already run, by module, recipe and bound arguments.
    done: HashSet<(usize, usize, String)>,
    /// Evaluated `choices(...)` by module, recipe and parameter.
    choices: HashMap<(usize, usize, usize), Vec<String>>,
}

fn error(message: impl Into<String>) -> StepStatus {
    StepStatus::Error { message: message.into() }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// What a script's environment adds to jig's own, and what each entry is.
type Environment = (Vec<(String, String)>, Vec<String>);

impl<'a> Session<'a> {
    /// An evaluation failure as a status. Once the run is cancelled, whatever
    /// went wrong is a consequence of that.
    fn fail(&self, error: EvalError) -> StepStatus {
        if self.opts.cancel.is_cancelled() {
            return StepStatus::Cancelled;
        }
        StepStatus::Error { message: error.render(&self.project.sources, &self.opts.invocation_dir) }
    }

    /// An error message, prefixed with `path:line:col: ` when a span is known.
    fn error_at(&self, span: Option<Span>, message: String) -> StepStatus {
        match span {
            Some(span) => {
                error(format!("{}: {message}", eval::location(&self.project.sources, &self.opts.invocation_dir, span)))
            }
            None => error(message),
        }
    }

    fn working_dir(&self, recipe: &Recipe) -> PathBuf {
        if recipe.no_cd { self.opts.invocation_dir.clone() } else { recipe.dir.clone() }
    }

    fn invoke(&mut self, invocation: &Invocation) -> Result<(), StepStatus> {
        let Some((m, r)) = self.project.resolve(&invocation.recipe) else {
            return Err(self.unknown_recipe(&invocation.recipe));
        };
        let supplied = invocation
            .args
            .iter()
            .map(|(name, value)| Supplied { name: name.clone(), value: value.clone(), span: None })
            .collect();
        let locals = self.bind(m, r, supplied, true)?;
        self.execute(m, r, locals, 0)
    }

    fn unknown_recipe(&self, path: &[String]) -> StepStatus {
        let project = self.project;
        if project.module(path).is_some() {
            return error(if path.is_empty() {
                "no recipe was named and the jigfile has no `[default]` recipe".to_string()
            } else {
                format!("module `{}` has no `[default]` recipe; name a recipe to run", path.join(" "))
            });
        }
        // Find the first segment that does not resolve.
        let mut module = 0;
        for (index, segment) in path.iter().enumerate() {
            let current = &project.modules[module];
            let child = current.children.iter().find(|c| project.modules[**c].name == *segment);
            match child {
                Some(child) if index + 1 < path.len() => module = *child,
                _ => {
                    let what = if index + 1 < path.len() { "module" } else { "recipe" };
                    let mut message = format!("unknown {what} `{}`", path[..=index].join(" "));
                    let candidates = current
                        .recipes
                        .iter()
                        .map(|r| r.name.as_str())
                        .chain(current.aliases.iter().map(|a| a.name.as_str()))
                        .chain(current.children.iter().map(|c| project.modules[*c].name.as_str()));
                    if let Some(help) = suggest::did_you_mean(segment, candidates) {
                        message.push_str("\nhelp: ");
                        message.push_str(&help);
                    }
                    return error(message);
                }
            }
        }
        error(format!("unknown recipe `{}`", path.join(" ")))
    }

    /// A value that a parameter cannot take, as a status.
    fn invalid(&self, what: &str, param: &crate::project::Param, origin: Origin, problem: Problem) -> StepStatus {
        let mut message = format!("invalid {what} for `{}`: {}", param.display(), problem.message);
        if let Some(help) = problem.help {
            message.push_str("\nhelp: ");
            message.push_str(&help);
        }
        self.error_at(origin.span(), message)
    }

    /// Bind and validate the parameters of a recipe (DESIGN.md 1.8, steps 1
    /// and 2). `from_user` says the values come from the invocation rather
    /// than from a dependency written in the jigfile.
    fn bind(&mut self, m: usize, r: usize, supplied: Vec<Supplied>, from_user: bool) -> Result<Vec<Local>, StepStatus> {
        let project = self.project;
        let scopes = self.scopes;
        let recipe = &project.modules[m].recipes[r];
        for given in &supplied {
            if recipe.params.iter().all(|p| p.name != given.name) {
                let problem = args::unknown_parameter(recipe, &given.name);
                let mut message = problem.message;
                if let Some(help) = problem.help {
                    message.push_str("\nhelp: ");
                    message.push_str(&help);
                }
                return Err(self.error_at(given.span, message));
            }
        }
        let mut locals: Vec<Local> = Vec::with_capacity(recipe.params.len());
        for (p, param) in recipe.params.iter().enumerate() {
            let secret = param.ty.is_secret();
            let given: Vec<&Supplied> = supplied.iter().filter(|s| s.name == param.name).collect();
            let (value, origin) = if let Some(value) = args::combine(param, given.iter().map(|s| &s.value)) {
                let span = given.last().and_then(|s| s.span);
                let origin = if from_user { Origin::User } else { Origin::Dependency(span) };
                let checked =
                    args::check_type(param, &value).map_err(|problem| self.invalid("value", param, origin, problem))?;
                (checked, origin)
            } else if let Some(default) = &param.default {
                let scope = Scope { module: &scopes[m], locals: &locals };
                let value = eval(default, &scope).map_err(|e| self.fail(e))?;
                let origin = Origin::Default(Some(default.span));
                let checked = param.ty.check(&value).map_err(|reason| {
                    // A reason may quote the value, which a secret's must never be.
                    let message = if secret { "not a valid secret value".to_string() } else { reason };
                    self.invalid("default", param, origin, Problem { message, help: None })
                })?;
                (checked, origin)
            } else if param.option && param.ty.is_bool() {
                (Value::Bool(false), Origin::Default(None))
            } else {
                let what = if param.option { "option" } else { "argument" };
                let display = param.display();
                return Err(error(format!("missing required {what} `{display}` for recipe `{}`", recipe.name)));
            };
            let value = self.validate(m, r, p, value, origin)?;
            locals.push(Local {
                name: param.name.clone(),
                value: Some(value),
                secret,
                option: param.option,
                negatable: param.negatable,
            });
        }
        Ok(locals)
    }

    /// The checks that need the outside world: paths and `choices`.
    fn validate(&mut self, m: usize, r: usize, p: usize, value: Value, origin: Origin) -> Result<Value, StepStatus> {
        let recipe = &self.project.modules[m].recipes[r];
        let param = &recipe.params[p];
        match param.ty.item() {
            Type::Path { must } => {
                // What the user typed is relative to where they typed it;
                // what the jigfile says is relative to where the recipe runs.
                let cwd = self.working_dir(recipe);
                let from_user = matches!(origin, Origin::User);
                let base = if from_user { self.opts.invocation_dir.clone() } else { cwd.clone() };
                let rewrite = from_user && !same_dir(&cwd, &base);
                let is_default = matches!(origin, Origin::Default(_));
                let mut check = |item: &Value| -> Result<Value, StepStatus> {
                    let text = item.to_string();
                    args::check_path(*must, &text, &base, is_default)
                        .map_err(|problem| self.invalid("value", param, origin, problem))?;
                    if rewrite && !text.is_empty() && Path::new(&text).is_relative() {
                        return Ok(Value::Str(eval::absolute(&base, Path::new(&text)).to_string_lossy().into_owned()));
                    }
                    if text.starts_with('-') {
                        // A path is not an option: say so in a way that every
                        // program understands.
                        return Ok(Value::Str(format!("./{text}")));
                    }
                    Ok(item.clone())
                };
                match &value {
                    Value::List(items) => Ok(Value::List(items.iter().map(&mut check).collect::<Result<_, _>>()?)),
                    scalar => check(scalar),
                }
            }
            Type::Choices { .. } => {
                let Some(expr) = &param.choices else { return Ok(value) };
                if !self.choices.contains_key(&(m, r, p)) {
                    let allowed = allowed_values(expr, &self.scopes[m]).map_err(|e| self.fail(e))?;
                    self.choices.insert((m, r, p), allowed);
                }
                let allowed = &self.choices[&(m, r, p)];
                for item in args::items(&value) {
                    args::check_choice(&item.to_string(), allowed)
                        .map_err(|problem| self.invalid("value", param, origin, problem))?;
                }
                Ok(value)
            }
            _ => Ok(value),
        }
    }

    /// Run one recipe with bound parameters: confirm, dependencies, script.
    /// `depth` counts the dependency levels above this recipe.
    fn execute(&mut self, m: usize, r: usize, locals: Vec<Local>, depth: usize) -> Result<(), StepStatus> {
        let project = self.project;
        let scopes = self.scopes;
        let module = &project.modules[m];
        let recipe = &module.recipes[r];
        let key = (m, r, format!("{:?}", locals.iter().map(|l| &l.value).collect::<Vec<_>>()));
        if self.done.contains(&key) {
            return Ok(());
        }
        if self.opts.cancel.is_cancelled() {
            return Err(StepStatus::Cancelled);
        }
        let mut path = module.path.clone();
        path.push(recipe.name.clone());
        if depth > MAX_DEPENDENCY_DEPTH {
            return Err(error(format!(
                "dependencies are nested more than {MAX_DEPENDENCY_DEPTH} levels deep at `{}`",
                path.join(" ")
            )));
        }
        let scope = Scope { module: &scopes[m], locals: &locals };

        if let Some(message) = &recipe.confirm
            && !self.opts.dry_run
        {
            let message = match message {
                Some(expr) => eval(expr, &scope).map_err(|e| self.fail(e))?.to_string(),
                None => format!("Run `{}`?", path.join(" ")),
            };
            if !self.sink.confirm(&ConfirmRequest { recipe: path.clone(), message }) {
                return Err(error(format!("recipe `{}` was not confirmed", path.join(" "))));
            }
        }

        for dep in &recipe.deps {
            let target = &project.modules[dep.module].recipes[dep.recipe];
            let mut supplied = Vec::with_capacity(dep.args.len());
            for (index, value) in &dep.args {
                let (value, span) = match value {
                    DepValue::Expr(expr) => (eval(expr, &scope).map_err(|e| self.fail(e))?, expr.span),
                    DepValue::Flag(flag, span) => (Value::Bool(*flag), *span),
                };
                supplied.push(Supplied { name: target.params[*index].name.clone(), value, span: Some(span) });
            }
            let bound = self.bind(dep.module, dep.recipe, supplied, false)?;
            self.execute(dep.module, dep.recipe, bound, depth + 1)?;
        }

        if self.opts.cancel.is_cancelled() {
            return Err(StepStatus::Cancelled);
        }
        let Rendered { script, values, spans } = render_body(&recipe.ast.body, &scope).map_err(|e| self.fail(e))?;
        let runs = !self.opts.dry_run && !recipe.ast.body.is_empty();
        // What the script is given: its environment, with the variables
        // that carry the interpolated values last, so that nothing else
        // takes their place.
        let (mut env, origins) = if runs { self.environment(m, recipe, &locals)? } else { Default::default() };
        let first_value = env.len();
        if runs {
            env.extend(values.iter().map(|variable| (variable.name.clone(), variable.value.clone())));
        }

        let step = StepId(self.next_step);
        self.next_step += 1;
        self.sink.event(RunEvent::StepStarted { step, recipe: path, script: script.clone(), values });
        let started = Instant::now();
        let status = if runs {
            let cwd = self.working_dir(recipe);
            let sink = &mut *self.sink;
            let as_file = shell::is_shebang(&recipe.ast.body);
            let script = Script { text: &script, shell: &module.shell, cwd: &cwd, env: &env, as_file };
            let outcome = try_run_script(&script, self.opts.stdio, &self.opts.cancel, &mut |stream, data| {
                sink.event(RunEvent::Output { step, stream, data })
            });
            match outcome {
                Ok(status) => status,
                Err(failure) => {
                    // A value too large to pass: say whose it is.
                    let subject = failure.oversized.map(|at| match at.checked_sub(first_value) {
                        Some(value) => match spans.get(value) {
                            Some(span) => format!("the value of `{}`", project.sources.text(*span)),
                            None => "an interpolated value".to_string(),
                        },
                        None => origins.get(at).cloned().unwrap_or_else(|| "a value".to_string()),
                    });
                    match subject {
                        Some(subject) => StepStatus::Error { message: format!("{subject} is {}", failure.message) },
                        None => failure.into_status(),
                    }
                }
            }
        } else {
            StepStatus::Success
        };
        let duration_ms = started.elapsed().as_millis() as u64;
        self.sink.event(RunEvent::StepFinished { step, status: status.clone(), duration_ms });
        if !status.is_success() {
            return Err(status);
        }
        self.done.insert(key);
        Ok(())
    }

    /// What a script's environment adds to jig's own: dotenv values, then
    /// exported variables, then the parameters (later entries win). With
    /// it, what each entry is, for messages.
    fn environment(&self, m: usize, recipe: &Recipe, locals: &[Local]) -> Result<Environment, StepStatus> {
        let module = &self.project.modules[m];
        let scope = &self.scopes[m];
        let mut env = scope.dotenv_additions().map_err(error)?;
        let mut origins: Vec<String> = env.iter().map(|(name, _)| format!("`{name}` from the dotenv file")).collect();
        for variable in &module.variables {
            if variable.export || module.export_all {
                let name = &variable.name.node;
                if let Some(value) = scope.variable(name, variable.name.span) {
                    env.push((name.replace('-', "_"), value.map_err(|e| self.fail(e))?.to_env()));
                    origins.push(format!("the exported variable `{name}`"));
                }
            }
        }
        for (param, local) in recipe.params.iter().zip(locals) {
            if let Some(value) = &local.value {
                env.push((param.env_name.clone(), value.to_env()));
                origins.push(format!("the value of parameter `{}`", param.name));
            }
        }
        Ok((env, origins))
    }
}
