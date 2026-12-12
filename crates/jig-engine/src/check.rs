//! Semantic analysis: turns the modules as written into their checked form,
//! reporting every rule of DESIGN.md that the source breaks.

use crate::eval::{self, DotenvSpec, EvalError, Globals, Local, ModuleScope, Scope};
use crate::load::{RawModule, RawRecipe};
use crate::project::{Alias, Dep, DepValue, Module, Param, Recipe};
use crate::render::{self, Place};
use crate::shell::{self, Family};
use crate::suggest;
use jig_model::ast::{self, Expr, ExprKind, StrPart, TypeExpr, TypeKind};
use jig_model::schema::{DefaultSchema, Example};
use jig_model::{Diagnostic, SourceMap, Span, Type, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Environment variables that a parameter or an exported variable may not
/// replace: they change how the script's shell, or everything it starts,
/// behaves.
const DENIED_ENV_NAMES: [&str; 13] = [
    "PATH",
    "HOME",
    "PWD",
    "IFS",
    "SHELL",
    "BASH_ENV",
    "ENV",
    "PS4",
    "PROMPT_COMMAND",
    "SHELLOPTS",
    "BASHOPTS",
    "CDPATH",
    "TMPDIR",
];
/// The dynamic loader's variables, on Linux and on macOS.
const DENIED_ENV_PREFIXES: [&str; 2] = ["LD_", "DYLD_"];
/// Names that zsh gives a meaning of its own: `path` is tied to `PATH`,
/// and so on. An exported variable of that name takes the place of the
/// special parameter.
const ZSH_SPECIAL_NAMES: [&str; 7] = ["path", "cdpath", "fpath", "manpath", "status", "argv", "pipestatus"];

/// What an environment variable called `name` would displace, if anything.
fn displaced_by(name: &str, zsh: bool) -> Option<String> {
    if name.starts_with(render::VARIABLE_PREFIX) {
        // Not a variable of the system's, but one of jig's own.
        Some(format!(
            "one of the variables that carry interpolated values to a script (their names start with `{}`)",
            render::VARIABLE_PREFIX
        ))
    } else if DENIED_ENV_NAMES.contains(&name) || DENIED_ENV_PREFIXES.iter().any(|prefix| name.starts_with(prefix)) {
        Some(format!("the environment variable `${name}`"))
    } else if zsh && ZSH_SPECIAL_NAMES.contains(&name) {
        Some(format!("zsh's special parameter `${name}`"))
    } else {
        None
    }
}

fn is_zsh(family: &Family) -> bool {
    matches!(family, Family::Posix { zsh: true })
}

/// Where each parameter is, by name (the first, if a name is repeated).
fn index_of(params: &[ParamName]) -> HashMap<String, usize> {
    let mut index = HashMap::with_capacity(params.len());
    for (position, param) in params.iter().enumerate() {
        index.entry(param.name.clone()).or_insert(position);
    }
    index
}
const RESERVED_NAMES: [&str; 2] = ["help", "h"];
const SETTINGS: [&str; 3] = ["shell", "dotenv", "export"];
/// Bound on the recursion of the cycle searches. Chains this long are
/// rejected when they are evaluated or run, long before they are a cycle.
const MAX_WALK_DEPTH: usize = 1000;
/// How many did-you-mean suggestions one load works out. Beyond that many
/// mistakes, the names are reported without a guess.
const MAX_SUGGESTIONS: usize = 200;

/// Check every module. Problems are appended to `diagnostics`; the returned
/// modules are only meaningful when none of them is an error.
pub(crate) fn analyze(
    raws: Vec<RawModule>,
    sources: &SourceMap,
    jigfile: &Path,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<Module> {
    let globals = Globals {
        jigfile: jigfile.to_path_buf(),
        jigfile_dir: jigfile.parent().map(Path::to_path_buf).unwrap_or_default(),
        runtime: None,
    };
    let seen = diagnostics.iter().map(diagnostic_key).collect();
    let errors = diagnostics.iter().filter(|d| d.is_error()).count();
    let mut cx = Cx {
        sources,
        diagnostics,
        seen,
        errors,
        too_deep: false,
        suggestions: MAX_SUGGESTIONS,
        shell: Vec::new(),
        variable_names: HashSet::new(),
        integers: Integers::default(),
    };
    let children: Vec<Vec<(String, Span)>> = raws
        .iter()
        .map(|raw| {
            raw.children
                .iter()
                .filter_map(|c| raws[*c].decl.as_ref().map(|decl| (decl.name.node.clone(), decl.name.span)))
                .collect()
        })
        .collect();
    // Variables referenced anywhere in each module, for the unused warning.
    let mut used: Vec<HashSet<String>> = raws.iter().map(|_| HashSet::new()).collect();

    let mut modules: Vec<Module> = Vec::with_capacity(raws.len());
    for (index, raw) in raws.into_iter().enumerate() {
        modules.push(cx.module(raw, &children[index], &globals, &mut used[index]));
    }
    // Dependencies need the parameters of every recipe, so they come second.
    for index in 0..modules.len() {
        let scope = modules[index].scope(&globals);
        cx.shell = modules[index].shell.clone();
        cx.variable_names = modules[index].variables.iter().map(|v| v.name.node.clone()).collect();
        cx.integers = Integers::of(&modules[index].variables);
        let resolved: Vec<Vec<Dep>> = modules[index]
            .recipes
            .iter()
            .map(|recipe| cx.dependencies(&modules, index, recipe, &scope, &mut used[index]))
            .collect();
        drop(scope);
        for (recipe, deps) in modules[index].recipes.iter_mut().zip(resolved) {
            recipe.deps = deps;
        }
    }
    cx.dependency_cycles(&modules);
    for (module, used) in modules.iter().zip(&used) {
        cx.unused_variables(module, used);
    }
    modules
}

struct Cx<'a> {
    sources: &'a SourceMap,
    diagnostics: &'a mut Vec<Diagnostic>,
    /// What has been reported, so that nothing is reported twice.
    seen: HashSet<(String, Vec<Span>)>,
    /// How many of the diagnostics are errors.
    errors: usize,
    /// An over-long chain of variable definitions has been reported.
    too_deep: bool,
    /// How many more did-you-mean suggestions this load will work out.
    suggestions: usize,
    /// The `shell` setting of the module being checked.
    shell: Vec<String>,
    /// The names of that module's variables.
    variable_names: HashSet<String>,
    /// Which of those variables are integers by their definitions, as far
    /// as that has been worked out (see `is_integer`).
    integers: Integers,
}

/// What makes two diagnostics the same report.
fn diagnostic_key(diagnostic: &Diagnostic) -> (String, Vec<Span>) {
    (diagnostic.message.clone(), diagnostic.labels.iter().map(|label| label.span).collect())
}

/// The result of evaluating an expression at load time.
enum Const {
    /// The value, and whether it depends on the machine (`os()` and friends).
    Value(Value, bool),
    /// Not known until the recipe runs.
    Dynamic,
    /// Evaluation failed; the problem has been reported.
    Failed,
}

/// A parameter as far as name resolution is concerned.
#[derive(Clone)]
struct ParamName {
    name: String,
    secret: bool,
    /// Its type is `int`: whatever it is given, its value is an integer.
    int: bool,
}

/// What is known of a module's variables for [`is_integer`].
#[derive(Default)]
struct Integers {
    /// Where each variable is defined, by name.
    index: HashMap<String, usize>,
    /// Whether a variable is an integer by its definition; `None` while
    /// that is being worked out.
    known: HashMap<String, Option<bool>>,
}

impl Integers {
    fn of(variables: &[ast::Variable]) -> Integers {
        let mut index = HashMap::with_capacity(variables.len());
        for (position, variable) in variables.iter().enumerate() {
            index.entry(variable.name.node.clone()).or_insert(position);
        }
        Integers { index, known: HashMap::new() }
    }
}

/// How long a chain of variables defined by one another is followed.
const MAX_INTEGER_CHAIN: usize = 100;

/// Whether `expr` is an integer whatever it evaluates to, as the jigfile
/// alone tells: where the shell evaluates what a variable holds, nothing
/// else may be passed. That is the case for
///
/// - an integer literal;
/// - a parameter of type `int`;
/// - `len(...)` and `num_cpus()`;
/// - the sum of two such expressions, one in parentheses, and an `if`
///   whose branches both are;
/// - a variable of the module that is defined by such an expression.
///
/// Anything else is not known to be an integer, whatever its value turns
/// out to be: a string that holds digits, the output of a backtick,
/// `env(...)`, a float.
fn is_integer(expr: &Expr, names: Option<&Names<'_>>, variables: &[ast::Variable], integers: &mut Integers) -> bool {
    integer_at(expr, names, variables, integers, 0)
}

fn integer_at(
    expr: &Expr,
    names: Option<&Names<'_>>,
    variables: &[ast::Variable],
    integers: &mut Integers,
    depth: usize,
) -> bool {
    match &expr.kind {
        ExprKind::Int(_) => true,
        ExprKind::Paren(inner) => integer_at(inner, names, variables, integers, depth),
        ExprKind::Binary { op: ast::BinaryOp::Add, lhs, rhs } => {
            integer_at(lhs, names, variables, integers, depth) && integer_at(rhs, names, variables, integers, depth)
        }
        ExprKind::If { then, otherwise, .. } => {
            integer_at(then, names, variables, integers, depth)
                && integer_at(otherwise, names, variables, integers, depth)
        }
        ExprKind::Call { name, .. } => matches!(name.node.as_str(), "len" | "num_cpus"),
        ExprKind::Var(name) => {
            // A parameter in scope comes before a variable of that name.
            let param = names.and_then(|names| {
                let position = names.index?.get(name.as_str()).copied()?;
                (position < names.visible).then(|| &names.params[position])
            });
            match param {
                Some(param) => param.int && !param.secret,
                None => variable_is_integer(name, variables, integers, depth),
            }
        }
        _ => false,
    }
}

fn variable_is_integer(name: &str, variables: &[ast::Variable], integers: &mut Integers, depth: usize) -> bool {
    match integers.known.get(name) {
        Some(Some(answer)) => return *answer,
        // Defined by way of itself: an error, reported elsewhere.
        Some(None) => return false,
        None => {}
    }
    let Some(variable) = integers.index.get(name).and_then(|position| variables.get(*position)) else {
        return false;
    };
    if depth >= MAX_INTEGER_CHAIN {
        return false;
    }
    integers.known.insert(name.to_string(), None);
    // (Parameters are not in scope in the definition of a variable.)
    let answer = integer_at(&variable.value, None, variables, integers, depth + 1);
    integers.known.insert(name.to_string(), Some(answer));
    answer
}

/// Why parameters beyond the visible ones cannot be used.
#[derive(Clone, Copy)]
enum Hidden {
    /// In a default: the parameter is declared later.
    DeclaredLater,
    /// In `choices(...)`, which is evaluated without any arguments.
    InChoices,
}

/// What an expression may refer to.
struct Names<'a> {
    variables: &'a [ast::Variable],
    params: &'a [ParamName],
    /// Where each parameter is, by name; `None` when there are none.
    index: Option<&'a HashMap<String, usize>>,
    /// `params[..visible]` are in scope.
    visible: usize,
    hidden: Hidden,
}

#[derive(Clone, Copy, PartialEq)]
enum Target {
    Recipe,
    Module,
    Alias,
}

impl Target {
    fn describe(self) -> &'static str {
        match self {
            Target::Recipe => "a recipe",
            Target::Module => "a module",
            Target::Alias => "an alias",
        }
    }
}

struct AttrSpec {
    name: &'static str,
    targets: &'static [Target],
    repeatable: bool,
    /// The ways to write it.
    usage: &'static [&'static str],
}

const ATTRIBUTES: &[AttrSpec] = &[
    AttrSpec {
        name: "group",
        targets: &[Target::Recipe, Target::Module],
        repeatable: false,
        usage: &["[group(\"name\")]"],
    },
    AttrSpec {
        name: "private",
        targets: &[Target::Recipe, Target::Module, Target::Alias],
        repeatable: false,
        usage: &["[private]"],
    },
    AttrSpec { name: "default", targets: &[Target::Recipe], repeatable: false, usage: &["[default]"] },
    AttrSpec {
        name: "confirm",
        targets: &[Target::Recipe],
        repeatable: false,
        usage: &["[confirm]", "[confirm(\"message\")]"],
    },
    AttrSpec {
        name: "example",
        targets: &[Target::Recipe],
        repeatable: true,
        usage: &["[example(\"command\")]", "[example(\"command\", \"description\")]"],
    },
    AttrSpec {
        name: "doc",
        targets: &[Target::Recipe, Target::Module],
        repeatable: false,
        usage: &["[doc(\"text\")]"],
    },
    AttrSpec { name: "no-cd", targets: &[Target::Recipe], repeatable: false, usage: &["[no-cd]"] },
];

#[derive(Default)]
struct Attrs {
    group: Option<String>,
    private: bool,
    default: Option<Span>,
    confirm: Option<Option<Expr>>,
    examples: Vec<Example>,
    doc: Option<String>,
    no_cd: bool,
}

/// Visit `expr` and every expression nested in it.
fn walk(expr: &Expr, visit: &mut dyn FnMut(&Expr)) {
    visit(expr);
    match &expr.kind {
        ExprKind::Str(parts) | ExprKind::Backtick(parts) => {
            for part in parts {
                if let StrPart::Interp(inner) = part {
                    walk(inner, visit);
                }
            }
        }
        ExprKind::List(items) => items.iter().for_each(|item| walk(item, visit)),
        ExprKind::Call { args, .. } => args.iter().for_each(|arg| walk(arg, visit)),
        ExprKind::Unary { expr: inner, .. } | ExprKind::Paren(inner) => walk(inner, visit),
        ExprKind::Binary { lhs, rhs, .. } => {
            walk(lhs, visit);
            walk(rhs, visit);
        }
        ExprKind::If { cond, then, otherwise } => {
            walk(cond, visit);
            walk(then, visit);
            walk(otherwise, visit);
        }
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Var(_) => {}
    }
}

/// The text of a string literal without interpolations.
fn literal(expr: &Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::Str(parts) => parts
            .iter()
            .map(|part| match part {
                StrPart::Lit(text) => Some(text.as_str()),
                StrPart::Interp(_) => None,
            })
            .collect(),
        ExprKind::Paren(inner) => literal(inner),
        _ => None,
    }
}

/// Whether a parameter of type `ty` always holds one integer.
fn is_int(ty: &Type) -> bool {
    matches!(ty, Type::Int { .. })
}

fn is_secret(ty: &Option<TypeExpr>) -> bool {
    match ty.as_ref().map(|t| &t.kind) {
        Some(TypeKind::Secret) => true,
        Some(TypeKind::List(item)) => matches!(item.kind, TypeKind::Secret),
        _ => false,
    }
}

/// `a`, `a and b`, `a, b and c`.
fn list_of(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

fn strip_parens(text: &str) -> &str {
    let text = text.trim();
    text.strip_prefix('(').and_then(|t| t.strip_suffix(')')).map_or(text, str::trim)
}

/// Check a value against a parameter's type, letting a scalar stand for one
/// item of a list parameter.
pub(crate) fn check_argument(ty: &Type, value: &Value) -> Result<Value, String> {
    match (ty, value) {
        (Type::List { item }, scalar) if !matches!(scalar, Value::List(_)) => item.check(scalar),
        _ => ty.check(value),
    }
}

impl Cx<'_> {
    fn report(&mut self, diagnostic: Diagnostic) {
        if self.seen.insert(diagnostic_key(&diagnostic)) {
            self.errors += usize::from(diagnostic.is_error());
            self.diagnostics.push(diagnostic);
        }
    }

    fn error(&mut self, error: EvalError) {
        self.report(error.into_diagnostic());
    }

    /// The candidate closest to `name`, while the load's allowance of
    /// suggestions lasts: each one compares the name with every candidate,
    /// which a file full of mistakes must not turn into hours.
    fn closest<'c>(&mut self, name: &str, candidates: impl IntoIterator<Item = &'c str>) -> Option<&'c str> {
        self.suggestions = self.suggestions.checked_sub(1)?;
        suggest::closest(name, candidates)
    }

    fn did_you_mean<'c>(&mut self, name: &str, candidates: impl IntoIterator<Item = &'c str>) -> Option<String> {
        self.closest(name, candidates).map(|close| format!("did you mean `{close}`?"))
    }

    fn error_count(&self) -> usize {
        self.errors
    }

    fn text(&self, span: Span) -> &str {
        self.sources.text(span)
    }

    // ---- expressions ------------------------------------------------------

    /// Resolve every name and call in `expr`. Returns false if any is wrong.
    fn names(&mut self, expr: &Expr, names: &Names<'_>, used: &mut HashSet<String>) -> bool {
        let mut errors: Vec<EvalError> = Vec::new();
        let (sources, shell, variable_names) = (self.sources, &self.shell, &self.variable_names);
        let mut suggestions = self.suggestions;
        let mut integers = std::mem::take(&mut self.integers);
        walk(expr, &mut |e| match &e.kind {
            ExprKind::Var(name) => {
                let param = names.index.and_then(|index| index.get(name.as_str()).copied());
                let is_variable = variable_names.contains(name.as_str());
                match param {
                    Some(index) if index < names.visible => {
                        if names.params[index].secret {
                            errors.push(eval::secret_error(name, e.span));
                        }
                    }
                    _ if is_variable => {
                        used.insert(name.clone());
                    }
                    Some(index) => errors.push(match names.hidden {
                        Hidden::DeclaredLater if index == names.visible => EvalError {
                            help: Some("a default may only refer to parameters declared before it".to_string()),
                            label: "refers to itself",
                            ..EvalError::new(format!("the default of `{name}` refers to `{name}` itself"), e.span)
                        },
                        Hidden::DeclaredLater => EvalError {
                            help: Some("a default may only refer to parameters declared before it".to_string()),
                            label: "declared later",
                            ..EvalError::new(format!("parameter `{name}` is not available here"), e.span)
                        },
                        Hidden::InChoices => EvalError {
                            help: Some("`choices(...)` may use module variables and functions".to_string()),
                            label: "parameter used here",
                            ..EvalError::new(format!("`choices(...)` cannot refer to the parameter `{name}`"), e.span)
                        },
                    }),
                    None => {
                        let params =
                            names.params[..names.visible].iter().filter(|p| !p.secret).map(|p| p.name.as_str());
                        let variables = names.variables.iter().map(|v| v.name.node.as_str());
                        // (See `Cx::closest` for the allowance.)
                        errors.push(if suggestions > 0 {
                            suggestions -= 1;
                            eval::unknown_name(name, params.chain(variables), e.span)
                        } else {
                            eval::unknown_name(name, [], e.span)
                        });
                    }
                }
            }
            ExprKind::Call { name, args } => match eval::builtin(&name.node) {
                None => errors.push(eval::unknown_function(&name.node, name.span)),
                Some(function) => errors.extend(eval::arity_error(function, args.len(), e.span)),
            },
            // A backtick command is a script for the module's shell: every
            // interpolation in it must be somewhere a value can be referred to.
            ExprKind::Backtick(parts) => {
                let interpolations = parts.iter().filter_map(|part| match part {
                    StrPart::Interp(inner) => Some(inner),
                    StrPart::Lit(_) => None,
                });
                for (inner, place) in interpolations.zip(render::backtick_places(parts, shell)) {
                    let what = format!("{{{{{}}}}}", sources.text(inner.span));
                    // Where the shell evaluates a number, an integer may stand.
                    let integer = matches!(place, Place::Integer { .. })
                        && is_integer(inner, Some(names), names.variables, &mut integers);
                    errors.extend(place.refusal(&what, inner.span, Some(integer)));
                }
            }
            _ => {}
        });
        self.suggestions = suggestions;
        self.integers = integers;
        let ok = errors.is_empty();
        errors.into_iter().for_each(|error| self.error(error));
        ok
    }

    /// Evaluate `expr` without touching the outside world.
    fn constant(&mut self, expr: &Expr, scope: &ModuleScope<'_>, locals: &[Local]) -> Const {
        scope.take_platform_dependent();
        match eval::eval(expr, &Scope { module: scope, locals }) {
            Ok(value) => Const::Value(value, scope.take_platform_dependent()),
            Err(error) if error.not_const => Const::Dynamic,
            // Cycles are reported once, by `variable_cycles`.
            Err(error) if error.cycle => Const::Failed,
            // One report is enough for a chain that is too long.
            Err(error) if error.too_deep => {
                if !std::mem::replace(&mut self.too_deep, true) {
                    self.error(error);
                }
                Const::Failed
            }
            Err(error) => {
                self.error(error);
                Const::Failed
            }
        }
    }

    /// Names, then constant evaluation to catch errors that need no run.
    fn expression(
        &mut self,
        expr: &Expr,
        names: &Names<'_>,
        scope: &ModuleScope<'_>,
        locals: &[Local],
        used: &mut HashSet<String>,
    ) -> Const {
        if !self.names(expr, names, used) {
            return Const::Failed;
        }
        self.constant(expr, scope, &locals[..names.visible.min(locals.len())])
    }

    // ---- modules ----------------------------------------------------------

    fn module(
        &mut self,
        raw: RawModule,
        children: &[(String, Span)],
        globals: &Globals,
        used: &mut HashSet<String>,
    ) -> Module {
        let RawModule { name, path, decl, file_path, dir, settings, variables, aliases, recipes, children: child_ids } =
            raw;
        let scope = ModuleScope::new(globals, &dir, &[], &variables, None);

        self.variable_names = variables.iter().map(|v| v.name.node.clone()).collect();
        self.integers = Integers::of(&variables);
        // Settings are constants, so nothing in them is run by a shell.
        self.shell = Vec::new();
        let (shell, dotenv, export_all) = self.settings(&settings, &dir, &scope, used);
        self.shell = shell.clone();
        let zsh = is_zsh(&shell::command_family(shell.iter().map(String::as_str)))
            || recipes.iter().any(|recipe| is_zsh(&shell::body_family(&recipe.ast.body, &shell)));
        self.variables(&variables, &scope, export_all, zsh);
        self.item_names(&recipes, &aliases, children);

        let attrs = match &decl {
            Some(decl) => self.attributes(&decl.attributes, Target::Module, &[], &scope, used),
            None => Attrs::default(),
        };
        let doc = attrs.doc.or_else(|| decl.as_ref().and_then(|d| d.doc.clone()));

        let mut checked: Vec<Recipe> = Vec::with_capacity(recipes.len());
        let mut defaults: Vec<(usize, Span)> = Vec::new();
        for raw_recipe in recipes {
            let (recipe, default) = self.recipe(raw_recipe, &scope, used);
            if let Some(span) = default {
                defaults.push((checked.len(), span));
            }
            checked.push(recipe);
        }
        if let [(_, first), rest @ ..] = defaults.as_slice()
            && !rest.is_empty()
        {
            let mut diagnostic = Diagnostic::error("more than one recipe is marked `[default]`")
                .with_help("a module can have only one default recipe");
            for (_, span) in rest {
                diagnostic = diagnostic.with_label(*span, "another default");
            }
            self.report(diagnostic.with_label(*first, "first default"));
        }
        let default_recipe = defaults.first().map(|(index, _)| *index);
        if let Some((index, span)) = defaults.first() {
            let recipe = &checked[*index];
            if let Some(param) = recipe.params.iter().find(|p| p.required) {
                self.report(
                    Diagnostic::error(format!(
                        "the `[default]` recipe `{}` must be runnable with no arguments",
                        recipe.name
                    ))
                    .with_label(param.name_span, format!("`{}` is required", param.display()))
                    .with_label(*span, "marked as the default here")
                    .with_help(format!("give `{}` a default value", param.display())),
                );
            }
        }

        let mut index: HashMap<String, usize> = HashMap::with_capacity(checked.len() + aliases.len());
        for (position, recipe) in checked.iter().enumerate() {
            index.entry(recipe.name.clone()).or_insert(position);
        }
        let mut checked_aliases = Vec::new();
        for alias in &aliases {
            let private = self.attributes(&alias.attributes, Target::Alias, &[], &scope, used).private;
            match index.get(&alias.target.node).copied() {
                Some(target) => checked_aliases.push(Alias { name: alias.name.node.clone(), target, private }),
                None => {
                    let mut diagnostic = Diagnostic::error(format!(
                        "alias `{}` points to an unknown recipe `{}`",
                        alias.name.node, alias.target.node
                    ))
                    .with_label(alias.target.span, "no recipe with this name in this module");
                    if let Some(help) = self.did_you_mean(&alias.target.node, checked.iter().map(|r| r.name.as_str())) {
                        diagnostic = diagnostic.with_help(help);
                    }
                    self.report(diagnostic);
                }
            }
        }
        drop(scope);
        // Aliases resolve like names; a recipe wins over an alias of its name.
        for alias in &checked_aliases {
            index.entry(alias.name.clone()).or_insert(alias.target);
        }

        Module {
            index,
            name,
            path,
            file_path,
            dir,
            doc,
            group: attrs.group,
            private: attrs.private,
            shell,
            dotenv,
            export_all,
            variables,
            recipes: checked,
            aliases: checked_aliases,
            children: child_ids,
            default_recipe,
        }
    }

    fn settings(
        &mut self,
        settings: &[ast::Setting],
        dir: &Path,
        scope: &ModuleScope<'_>,
        used: &mut HashSet<String>,
    ) -> (Vec<String>, Option<DotenvSpec>, bool) {
        let mut shell: Vec<String> = vec!["sh".into(), "-eu".into(), "-c".into()];
        let mut dotenv = None;
        let mut export = false;
        let mut seen: HashMap<&str, Span> = HashMap::new();
        let names =
            Names { variables: scope.variables, params: &[], index: None, visible: 0, hidden: Hidden::DeclaredLater };
        for setting in settings {
            let name = setting.name.node.as_str();
            if !SETTINGS.contains(&name) {
                let mut diagnostic = Diagnostic::error(format!("unknown setting `{name}`"))
                    .with_label(setting.name.span, "not a setting")
                    .with_note(format!("the settings are {}", list_of(&SETTINGS.map(|s| format!("`{s}`")))));
                if let Some(help) = self.did_you_mean(name, SETTINGS) {
                    diagnostic = diagnostic.with_help(help);
                }
                self.report(diagnostic);
                continue;
            }
            if let Some(first) = seen.insert(name, setting.name.span) {
                self.report(
                    Diagnostic::error(format!("setting `{name}` is set more than once"))
                        .with_label(setting.name.span, "set again here")
                        .with_label(first, "first set here"),
                );
                continue;
            }
            // `set name` alone means true.
            let value = match &setting.value {
                None => Value::Bool(true),
                Some(expr) => match self.expression(expr, &names, scope, &[], used) {
                    Const::Value(value, _) => value,
                    Const::Failed => continue,
                    Const::Dynamic => {
                        self.report(
                            Diagnostic::error(format!("setting `{name}` must be a constant"))
                                .with_label(expr.span, "this needs to run something or read the environment")
                                .with_help("settings are fixed when the jigfile is loaded"),
                        );
                        continue;
                    }
                },
            };
            let span = setting.value.as_ref().map_or(setting.name.span, |e| e.span);
            let wrong = |cx: &mut Cx<'_>, expected: &str, help: &str| {
                cx.report(
                    Diagnostic::error(format!("setting `{name}` needs {expected}, got {}", value.describe()))
                        .with_label(span, format!("expected {expected}"))
                        .with_help(help),
                );
            };
            match name {
                "shell" => match &value {
                    Value::List(items) if !items.is_empty() && items.iter().all(|i| matches!(i, Value::Str(_))) => {
                        shell = items.iter().map(ToString::to_string).collect();
                    }
                    _ => wrong(
                        self,
                        "a non-empty list of strings",
                        "for example: `set shell := [\"bash\", \"-euo\", \"pipefail\", \"-c\"]`",
                    ),
                },
                "dotenv" => match &value {
                    Value::Bool(true) => dotenv = Some(DotenvSpec { path: dir.join(".env"), required: false }),
                    Value::Bool(false) => dotenv = None,
                    Value::Str(path) if !path.is_empty() => {
                        dotenv = Some(DotenvSpec { path: dir.join(path), required: true })
                    }
                    _ => wrong(
                        self,
                        "`true`, `false` or a path",
                        "for example: `set dotenv` or `set dotenv := \".env.local\"`",
                    ),
                },
                _ => match &value {
                    Value::Bool(b) => export = *b,
                    _ => wrong(self, "`true` or `false`", "write `set export` to export every variable"),
                },
            }
        }
        (shell, dotenv, export)
    }

    fn variables(&mut self, variables: &[ast::Variable], scope: &ModuleScope<'_>, export_all: bool, zsh: bool) {
        let mut seen: HashMap<&str, Span> = HashMap::new();
        for variable in variables {
            let env_name = variable.name.node.replace('-', "_");
            if (variable.export || export_all)
                && let Some(displaced) = displaced_by(&env_name, zsh)
            {
                self.report(
                    Diagnostic::error(format!("variable `{}` would replace {displaced}", variable.name.node))
                        .with_label(variable.name.span, "exported under this name")
                        .with_help("an exported variable is set for every script of the module; choose another name"),
                );
            }
            if let Some(first) = seen.get(variable.name.node.as_str()) {
                self.report(
                    Diagnostic::error(format!("variable `{}` is defined more than once", variable.name.node))
                        .with_label(variable.name.span, "redefined here")
                        .with_label(*first, "first defined here"),
                );
            } else {
                seen.insert(&variable.name.node, variable.name.span);
            }
        }
        let names = Names { variables, params: &[], index: None, visible: 0, hidden: Hidden::DeclaredLater };
        // Uses inside other variables only count once something else uses
        // those, so they are collected apart from the module's `used` set.
        let mut references: HashMap<&str, Vec<(String, Span)>> = HashMap::new();
        let mut resolved = true;
        for variable in variables {
            resolved &= self.names(&variable.value, &names, &mut HashSet::new());
            let refs = references.entry(&variable.name.node).or_default();
            walk(&variable.value, &mut |e| {
                if let ExprKind::Var(name) = &e.kind
                    && seen.contains_key(name.as_str())
                {
                    refs.push((name.clone(), e.span));
                }
            });
        }
        self.variable_cycles(variables, &references);
        if resolved {
            for variable in variables {
                self.constant(&variable.value, scope, &[]);
            }
        }
    }

    fn variable_cycles(&mut self, variables: &[ast::Variable], references: &HashMap<&str, Vec<(String, Span)>>) {
        #[derive(Clone, Copy, PartialEq)]
        enum State {
            Visiting,
            Done,
        }
        fn visit<'a>(
            name: &'a str,
            references: &'a HashMap<&str, Vec<(String, Span)>>,
            state: &mut HashMap<&'a str, State>,
            stack: &mut Vec<&'a str>,
            found: &mut Vec<(Vec<String>, Span)>,
        ) {
            state.insert(name, State::Visiting);
            stack.push(name);
            for (target, span) in references.get(name).map(Vec::as_slice).unwrap_or_default() {
                match state.get(target.as_str()) {
                    Some(State::Done) => {}
                    Some(State::Visiting) => {
                        let start = stack.iter().position(|n| *n == target).unwrap_or(0);
                        let mut chain: Vec<String> = stack[start..].iter().map(|n| n.to_string()).collect();
                        chain.push(target.clone());
                        found.push((chain, *span));
                    }
                    None if stack.len() < MAX_WALK_DEPTH => visit(target, references, state, stack, found),
                    None => {}
                }
            }
            stack.pop();
            state.insert(name, State::Done);
        }
        let mut state = HashMap::new();
        let mut found = Vec::new();
        for variable in variables {
            if !state.contains_key(variable.name.node.as_str()) {
                visit(&variable.name.node, references, &mut state, &mut Vec::new(), &mut found);
            }
        }
        for (chain, span) in found {
            let first = &chain[0];
            let message = if chain.len() == 2 {
                format!("variable `{first}` refers to itself")
            } else {
                let path: Vec<String> = chain.iter().map(|n| format!("`{n}`")).collect();
                format!("variable `{first}` depends on itself: {}", path.join(" -> "))
            };
            self.report(Diagnostic::error(message).with_label(span, "this reference closes the cycle"));
        }
    }

    /// Recipes, aliases and modules share one namespace per module.
    fn item_names(&mut self, recipes: &[RawRecipe], aliases: &[ast::Alias], children: &[(String, Span)]) {
        let recipes = recipes.iter().map(|r| ("recipe", &r.ast.name.node, r.ast.name.span));
        let modules = children.iter().map(|(name, span)| ("module", name, *span));
        let aliases = aliases.iter().map(|a| ("alias", &a.name.node, a.name.span));
        let mut seen: HashMap<&str, (&str, Span)> = HashMap::new();
        for (kind, name, span) in recipes.chain(modules).chain(aliases) {
            match seen.get(name.as_str()) {
                None => {
                    seen.insert(name, (kind, span));
                }
                Some((first_kind, first)) if *first_kind == kind => self.report(
                    Diagnostic::error(format!("{kind} `{name}` is defined more than once"))
                        .with_label(span, "redefined here")
                        .with_label(*first, "first defined here"),
                ),
                Some((first_kind, first)) => self.report(
                    Diagnostic::error(format!("`{name}` is both {} and {}", article(first_kind), article(kind)))
                        .with_label(span, format!("{kind} defined here"))
                        .with_label(*first, format!("{first_kind} defined here"))
                        .with_help("recipes, aliases and modules of one module share their names; rename one of them"),
                ),
            }
        }
    }

    // ---- attributes -------------------------------------------------------

    fn attributes(
        &mut self,
        attributes: &[ast::Attribute],
        target: Target,
        params: &[ParamName],
        scope: &ModuleScope<'_>,
        used: &mut HashSet<String>,
    ) -> Attrs {
        let mut attrs = Attrs::default();
        let mut seen: HashMap<&str, Span> = HashMap::new();
        for attribute in attributes {
            let name = attribute.name.node.as_str();
            let Some(spec) = ATTRIBUTES.iter().find(|a| a.name == name) else {
                let known: Vec<&str> =
                    ATTRIBUTES.iter().filter(|a| a.targets.contains(&target)).map(|a| a.name).collect();
                let mut diagnostic = Diagnostic::error(format!("unknown attribute `{name}`"))
                    .with_label(attribute.name.span, "not an attribute")
                    .with_note(format!(
                        "the attributes for {} are {}",
                        target.describe(),
                        list_of(&known.iter().map(|k| format!("`{k}`")).collect::<Vec<_>>())
                    ));
                if let Some(help) = self.did_you_mean(name, ATTRIBUTES.iter().map(|a| a.name)) {
                    diagnostic = diagnostic.with_help(help);
                }
                self.report(diagnostic);
                continue;
            };
            if !spec.targets.contains(&target) {
                let allowed: Vec<String> = spec.targets.iter().map(|t| t.describe().to_string()).collect();
                self.report(
                    Diagnostic::error(format!("attribute `{name}` cannot be applied to {}", target.describe()))
                        .with_label(attribute.name.span, format!("not valid on {}", target.describe()))
                        .with_help(format!("`{name}` applies to {}", list_of(&allowed).replace(" and ", " or "))),
                );
                continue;
            }
            if !spec.repeatable {
                if let Some(first) = seen.get(name) {
                    self.report(
                        Diagnostic::error(format!("attribute `{name}` is given more than once"))
                            .with_label(attribute.name.span, "repeated here")
                            .with_label(*first, "first given here"),
                    );
                    continue;
                }
                seen.insert(name, attribute.name.span);
            }
            let args = &attribute.args;
            let (min, max) = match name {
                "group" | "doc" => (1, 1),
                "confirm" => (0, 1),
                "example" => (1, 2),
                _ => (0, 0),
            };
            if args.len() < min || args.len() > max {
                let expected = match (min, max) {
                    (0, 0) => "no arguments".to_string(),
                    (1, 1) => "1 argument".to_string(),
                    (min, max) if min == max => format!("{min} arguments"),
                    (min, max) => format!("{min} to {max} arguments"),
                };
                let given = match args.len() {
                    0 => "none were given".to_string(),
                    1 => "1 was given".to_string(),
                    n => format!("{n} were given"),
                };
                self.report(
                    Diagnostic::error(format!("attribute `{name}` takes {expected}, but {given}"))
                        .with_label(attribute.span, "wrong number of arguments")
                        .with_help(format!(
                            "write {}",
                            spec.usage.iter().map(|form| format!("`{form}`")).collect::<Vec<_>>().join(" or ")
                        )),
                );
                continue;
            }
            match name {
                "group" => attrs.group = self.constant_string(name, &args[0], scope, used),
                "doc" => attrs.doc = self.constant_string(name, &args[0], scope, used),
                "private" => attrs.private = true,
                "default" => attrs.default = Some(attribute.name.span),
                "no-cd" => attrs.no_cd = true,
                "example" => {
                    let command = self.constant_string(name, &args[0], scope, used);
                    let description = match args.get(1) {
                        Some(arg) => self.constant_string(name, arg, scope, used).map(Some),
                        None => Some(None),
                    };
                    if let (Some(command), Some(description)) = (command, description) {
                        attrs.examples.push(Example { command, description });
                    }
                }
                _ => {
                    // `confirm`: the message is evaluated when the recipe runs
                    // and may use its parameters.
                    if let Some(message) = args.first() {
                        let index = index_of(params);
                        let names = Names {
                            variables: scope.variables,
                            params,
                            index: Some(&index),
                            visible: params.len(),
                            hidden: Hidden::DeclaredLater,
                        };
                        let locals: Vec<Local> = unbound_locals(params);
                        if let Const::Value(Value::List(_), _) = self.expression(message, &names, scope, &locals, used)
                        {
                            self.report(
                                Diagnostic::error("the `confirm` message must be a string, got a list")
                                    .with_label(message.span, "expected a string"),
                            );
                        }
                    }
                    attrs.confirm = Some(args.first().cloned());
                }
            }
        }
        attrs
    }

    /// An attribute argument that must be a string known at load time.
    fn constant_string(
        &mut self,
        attribute: &str,
        expr: &Expr,
        scope: &ModuleScope<'_>,
        used: &mut HashSet<String>,
    ) -> Option<String> {
        let names =
            Names { variables: scope.variables, params: &[], index: None, visible: 0, hidden: Hidden::DeclaredLater };
        match self.expression(expr, &names, scope, &[], used) {
            Const::Value(Value::Str(text), _) => Some(text),
            Const::Value(other, _) => {
                self.report(
                    Diagnostic::error(format!("attribute `{attribute}` needs a string, got {}", other.describe()))
                        .with_label(expr.span, "expected a string"),
                );
                None
            }
            Const::Dynamic => {
                self.report(
                    Diagnostic::error(format!("the argument of `{attribute}` must be a constant string"))
                        .with_label(expr.span, "not known until the recipe runs"),
                );
                None
            }
            Const::Failed => None,
        }
    }

    // ---- recipes ----------------------------------------------------------

    fn recipe(
        &mut self,
        raw: RawRecipe,
        scope: &ModuleScope<'_>,
        used: &mut HashSet<String>,
    ) -> (Recipe, Option<Span>) {
        let RawRecipe { ast, dir } = raw;
        let errors_before = self.error_count();
        let params = self.params(&ast, scope, used);
        let params_broken = self.error_count() > errors_before;
        let names: Vec<ParamName> = params
            .iter()
            .map(|p| ParamName { name: p.name.clone(), secret: p.ty.is_secret(), int: is_int(&p.ty) })
            .collect();
        let attrs = self.attributes(&ast.attributes, Target::Recipe, &names, scope, used);
        self.body(&ast, &params, &names, scope, used);
        let recipe = Recipe {
            name: ast.name.node.clone(),
            dir,
            params,
            deps: Vec::new(),
            doc: attrs.doc.or_else(|| ast.doc.clone()),
            group: attrs.group,
            private: attrs.private,
            confirm: attrs.confirm,
            examples: attrs.examples,
            no_cd: attrs.no_cd,
            params_broken,
            ast,
        };
        (recipe, attrs.default)
    }

    fn lower_type(&mut self, ty: &TypeExpr, in_list: bool) -> (Type, Option<Expr>) {
        match &ty.kind {
            TypeKind::String => (Type::String, None),
            TypeKind::Int { min, max } => {
                if let (Some(lo), Some(hi)) = (min, max)
                    && lo > hi
                {
                    self.report(
                        Diagnostic::error(format!("the range `{lo}..{hi}` is empty"))
                            .with_label(ty.span, "the lower bound is greater than the upper bound"),
                    );
                }
                (Type::Int { min: *min, max: *max }, None)
            }
            TypeKind::Float { min, max } => {
                if let (Some(lo), Some(hi)) = (min, max)
                    && lo > hi
                {
                    self.report(
                        Diagnostic::error(format!("the range `{lo}..{hi}` is empty"))
                            .with_label(ty.span, "the lower bound is greater than the upper bound"),
                    );
                }
                (Type::Float { min: *min, max: *max }, None)
            }
            TypeKind::Bool => {
                if in_list {
                    self.report(
                        Diagnostic::error("lists of `bool` are not allowed")
                            .with_label(ty.span, "not allowed as a list item")
                            .with_help("use a list of strings, or separate flags"),
                    );
                }
                (Type::Bool, None)
            }
            TypeKind::Path(must) => (Type::Path { must: *must }, None),
            TypeKind::Secret => (Type::Secret, None),
            TypeKind::Enum(values) => {
                let mut seen: HashMap<&str, Span> = HashMap::new();
                for value in values {
                    if let Some(first) = seen.insert(&value.node, value.span) {
                        self.report(
                            Diagnostic::warning(format!("the value `{}` is listed more than once", value.node))
                                .with_label(value.span, "repeated here")
                                .with_label(first, "first listed here"),
                        );
                    }
                }
                let mut listed: HashSet<&str> = HashSet::with_capacity(values.len());
                let unique: Vec<String> =
                    values.iter().filter(|value| listed.insert(&value.node)).map(|value| value.node.clone()).collect();
                (Type::Enum { values: unique }, None)
            }
            TypeKind::Choices(expr) => {
                (Type::Choices { source: self.text(expr.span).to_string() }, Some((**expr).clone()))
            }
            TypeKind::List(item) => {
                if in_list {
                    self.report(
                        Diagnostic::error("nested lists are not allowed")
                            .with_label(ty.span, "a list inside a list")
                            .with_help("a list parameter holds strings, numbers or paths"),
                    );
                    return self.lower_type(item, true);
                }
                let (item, choices) = self.lower_type(item, true);
                (Type::List { item: Box::new(item) }, choices)
            }
        }
    }

    fn params(&mut self, recipe: &ast::Recipe, scope: &ModuleScope<'_>, used: &mut HashSet<String>) -> Vec<Param> {
        let names: Vec<ParamName> = recipe
            .params
            .iter()
            .map(|p| ParamName {
                name: p.name.node.clone(),
                secret: is_secret(&p.ty),
                int: matches!(p.ty.as_ref().map(|t| &t.kind), Some(TypeKind::Int { .. })),
            })
            .collect();
        let index = index_of(&names);
        let locals = unbound_locals(&names);
        let mut params: Vec<Param> = Vec::with_capacity(recipe.params.len());
        for (position, param) in recipe.params.iter().enumerate() {
            let (option, short) = match &param.kind {
                ast::ParamKind::Positional => (false, None),
                ast::ParamKind::Option { short } => (true, short.as_ref().map(|s| s.node)),
            };
            let name = param.name.node.clone();
            let display = if option { format!("--{name}") } else { name.clone() };
            let (ty, choices) = match &param.ty {
                Some(ty) => self.lower_type(ty, false),
                None if option => (Type::Bool, None),
                None => (Type::String, None),
            };
            if let Some(expr) = &choices {
                let names = Names {
                    variables: scope.variables,
                    params: &names,
                    index: Some(&index),
                    visible: 0,
                    hidden: Hidden::InChoices,
                };
                if let Const::Value(value, _) = self.expression(expr, &names, scope, &[], used)
                    && !matches!(value, Value::List(_) | Value::Str(_))
                {
                    self.report(
                        Diagnostic::error(format!(
                            "`choices(...)` needs a list or a string of lines, got {}",
                            value.describe()
                        ))
                        .with_label(expr.span, "expected a list or a string"),
                    );
                }
            }

            let mut default_schema = None;
            let mut negatable = false;
            if let Some(default) = &param.default {
                let names = Names {
                    variables: scope.variables,
                    params: &names,
                    index: Some(&index),
                    visible: position,
                    hidden: Hidden::DeclaredLater,
                };
                let mut value = None;
                let mut unknown = false;
                match self.expression(default, &names, scope, &locals, used) {
                    Const::Value(constant, platform) => match ty.check(&constant) {
                        Ok(checked) => value = Some(checked),
                        // What is wrong on this machine may be right on another.
                        Err(_) if platform => unknown = true,
                        Err(problem) => {
                            let mut diagnostic =
                                Diagnostic::error(format!("invalid default for `{display}`: {problem}"))
                                    .with_label(default.span, mismatch_label(&ty, &constant));
                            if let Some(ty_expr) = &param.ty {
                                diagnostic = diagnostic.with_label(ty_expr.span, "the parameter's type");
                            } else if option {
                                diagnostic = diagnostic.with_help(format!(
                                    "an option without a type is a flag; give it one: `{display}: string`"
                                ));
                            }
                            if let (Type::Enum { values }, Value::Str(given)) = (ty.item(), &constant)
                                && let Some(help) = self.did_you_mean(given, values.iter().map(String::as_str))
                            {
                                diagnostic = diagnostic.with_help(help);
                            }
                            self.report(diagnostic);
                        }
                    },
                    Const::Dynamic => unknown = true,
                    Const::Failed => {}
                }
                negatable = option && ty.is_bool() && (unknown || value == Some(Value::Bool(true)));
                let env = match &default.kind {
                    ExprKind::Call { name, args } if name.node == "env" => args.first().and_then(literal),
                    _ => None,
                };
                default_schema = Some(DefaultSchema {
                    source: self.text(default.span).to_string(),
                    // A secret's default is never shown as a value.
                    value: value.filter(|_| !ty.is_secret()),
                    env,
                });
            }
            params.push(Param {
                env_name: name.replace('-', "_"),
                name,
                name_span: param.name.span,
                option,
                short,
                required: param.default.is_none() && !(option && ty.is_bool()),
                ty,
                choices,
                default: param.default.clone(),
                default_schema,
                negatable,
                doc: param.doc.clone(),
            });
        }
        let zsh = is_zsh(&shell::command_family(self.shell.iter().map(String::as_str)))
            || is_zsh(&shell::body_family(&recipe.body, &self.shell));
        self.param_rules(recipe, &params, zsh);
        params
    }

    /// The rules that relate parameters of one recipe to each other.
    fn param_rules(&mut self, recipe: &ast::Recipe, params: &[Param], zsh: bool) {
        let mut names: HashMap<&str, Span> = HashMap::new();
        let mut shorts: HashMap<char, (&Param, Span)> = HashMap::new();
        let mut env_names: HashMap<&str, &Param> = HashMap::new();
        let mut optional: Option<&Param> = None;
        let mut list: Option<&Param> = None;
        for (param, source) in params.iter().zip(&recipe.params) {
            let display = param.display();
            if RESERVED_NAMES.contains(&param.name.as_str()) {
                self.report(
                    Diagnostic::error(format!("`{}` is a reserved parameter name", param.name))
                        .with_label(param.name_span, "reserved for help")
                        .with_help("`--help` and `-h` always show a recipe's help"),
                );
            }
            if let Some(first) = names.get(param.name.as_str()) {
                self.report(
                    Diagnostic::error(format!("parameter `{}` is declared more than once", param.name))
                        .with_label(param.name_span, "declared again here")
                        .with_label(*first, "first declared here"),
                );
                continue;
            }
            names.insert(&param.name, param.name_span);

            if let ast::ParamKind::Option { short: Some(short) } = &source.kind {
                if short.node == 'h' {
                    self.report(
                        Diagnostic::error("the short flag `-h` is reserved")
                            .with_label(short.span, "reserved for help")
                            .with_help("`--help` and `-h` always show a recipe's help"),
                    );
                } else if let Some((first, first_span)) = shorts.get(&short.node) {
                    self.report(
                        Diagnostic::error(format!(
                            "the short flag `-{}` is used by both `{}` and `{display}`",
                            short.node,
                            first.display()
                        ))
                        .with_label(short.span, "used again here")
                        .with_label(*first_span, "first used here"),
                    );
                } else {
                    shorts.insert(short.node, (param, short.span));
                }
            }

            if let Some(displaced) = displaced_by(&param.env_name, zsh) {
                self.report(
                    Diagnostic::error(format!("parameter `{}` would replace {displaced}", param.name))
                        .with_label(param.name_span, "exported under this name")
                        .with_help("every parameter is exported to the script; choose another name"),
                );
            }
            if let Some(first) = env_names.get(param.env_name.as_str()) {
                self.report(
                    Diagnostic::error(format!(
                        "parameters `{}` and `{}` are both exported as `${}`",
                        first.name, param.name, param.env_name
                    ))
                    .with_label(param.name_span, format!("also exported as `${}`", param.env_name))
                    .with_label(first.name_span, format!("exported as `${}`", param.env_name))
                    .with_help("`-` becomes `_` in the environment variable name; rename one of them"),
                );
            } else {
                env_names.insert(&param.env_name, param);
            }

            if !param.option {
                if let Some(list) = list {
                    self.report(
                        Diagnostic::error(format!(
                            "positional `{}` follows the list parameter `{}`",
                            param.name, list.name
                        ))
                        .with_label(param.name_span, "nothing is left for this parameter")
                        .with_label(list.name_span, "this list takes every remaining argument")
                        .with_help("a list positional must be the last positional"),
                    );
                } else if param.required
                    && let Some(optional) = optional
                {
                    self.report(
                        Diagnostic::error(format!(
                            "required parameter `{}` follows optional parameter `{}`",
                            param.name, optional.name
                        ))
                        .with_label(param.name_span, "has no default")
                        .with_label(optional.name_span, "has a default")
                        .with_help(format!("move `{}` before `{}`, or give it a default", param.name, optional.name)),
                    );
                }
                if param.ty.is_list() {
                    list = Some(param);
                }
                if !param.required {
                    optional.get_or_insert(param);
                }
            }
        }
        // `--no-x` is the negation of a flag `x` that defaults to true.
        for param in params.iter().filter(|p| p.negatable) {
            let negation = format!("no-{}", param.name);
            if let Some(clash) = params.iter().find(|p| p.option && p.name == negation) {
                self.report(
                    Diagnostic::error(format!(
                        "`--{negation}` is both an option and the negation of `--{}`",
                        param.name
                    ))
                    .with_label(clash.name_span, "declared as an option here")
                    .with_label(param.name_span, format!("defaults to true, so it accepts `--{negation}`"))
                    .with_help("rename one of the two options"),
                );
            }
        }
    }

    fn body(
        &mut self,
        recipe: &ast::Recipe,
        params: &[Param],
        names: &[ParamName],
        scope: &ModuleScope<'_>,
        used: &mut HashSet<String>,
    ) {
        let index = index_of(names);
        let all = Names {
            variables: scope.variables,
            params: names,
            index: Some(&index),
            visible: names.len(),
            hidden: Hidden::DeclaredLater,
        };
        let locals = unbound_locals(names);
        let mut places = render::body_places(&recipe.body, &self.shell).into_iter();
        for fragment in &recipe.body.fragments {
            let ast::Fragment::Interpolation(interpolation) = fragment else { continue };
            let Some(place) = places.next() else { break };
            match &interpolation.kind {
                // Inserted as it is, wherever it is.
                ast::InterpKind::Raw(expr) => {
                    self.expression(expr, &all, scope, &locals, used);
                }
                ast::InterpKind::Quoted(expr) => {
                    self.expression(expr, &all, scope, &locals, used);
                    let what = self.text(interpolation.span).to_string();
                    // Where the shell evaluates a number, an integer may stand.
                    let integer = matches!(place, Place::Integer { .. })
                        && is_integer(expr, Some(&all), all.variables, &mut self.integers);
                    if let Some(refusal) = place.refusal(&what, interpolation.span, Some(integer)) {
                        self.error(refusal);
                    }
                }
                ast::InterpKind::Forward(name) => {
                    let text = format!("{{{{--{}}}}}", name.node);
                    match &place {
                        Place::Reference(context) => {
                            if let Some((message, help)) = render::forward_refusal(&text, *context) {
                                self.report(
                                    Diagnostic::error(message)
                                        .with_label(interpolation.span, "not a word of a command")
                                        .with_help(help),
                                );
                            }
                        }
                        refused => {
                            if let Some(refusal) = refused.refusal(&text, interpolation.span, None) {
                                self.error(refusal);
                            }
                        }
                    }
                    match params.iter().find(|p| p.name == name.node) {
                        Some(param) if param.ty.is_secret() => self.error(eval::secret_error(&name.node, name.span)),
                        Some(param) if param.option => {}
                        Some(_) => self.report(
                            Diagnostic::error(format!(
                                "`{text}` forwards an option, but `{}` is a positional parameter",
                                name.node
                            ))
                            .with_label(name.span, "not an option")
                            .with_help(format!("write `{{{{{}}}}}` to insert its value", name.node)),
                        ),
                        None => {
                            let mut diagnostic = Diagnostic::error(format!(
                                "`{text}` does not name an option of `{}`",
                                recipe.name.node
                            ))
                            .with_label(name.span, "no such option");
                            let options =
                                params.iter().filter(|p| p.option && !p.ty.is_secret()).map(|p| p.name.as_str());
                            if let Some(help) = self.did_you_mean(&name.node, options) {
                                diagnostic = diagnostic.with_help(help);
                            }
                            self.report(diagnostic);
                        }
                    }
                }
            }
        }
    }

    // ---- dependencies -----------------------------------------------------

    fn dependencies(
        &mut self,
        modules: &[Module],
        module: usize,
        recipe: &Recipe,
        scope: &ModuleScope<'_>,
        used: &mut HashSet<String>,
    ) -> Vec<Dep> {
        let names: Vec<ParamName> = recipe
            .params
            .iter()
            .map(|p| ParamName { name: p.name.clone(), secret: p.ty.is_secret(), int: is_int(&p.ty) })
            .collect();
        let index = index_of(&names);
        let all = Names {
            variables: scope.variables,
            params: &names,
            index: Some(&index),
            visible: names.len(),
            hidden: Hidden::DeclaredLater,
        };
        let locals = unbound_locals(&names);
        let mut deps = Vec::new();
        'deps: for dep in &recipe.ast.deps {
            let Some((last, prefix)) = dep.target.split_last() else { continue };
            let mut target_module = module;
            for segment in prefix {
                let children = &modules[target_module].children;
                match children.iter().find(|c| modules[**c].name == segment.node) {
                    Some(child) => target_module = *child,
                    None => {
                        let mut diagnostic = Diagnostic::error(format!("unknown module `{}`", segment.node))
                            .with_label(segment.span, "no such module here");
                        let candidates = children.iter().map(|c| modules[*c].name.as_str());
                        if let Some(help) = self.did_you_mean(&segment.node, candidates) {
                            diagnostic = diagnostic.with_help(help);
                        }
                        self.report(diagnostic);
                        continue 'deps;
                    }
                }
            }
            let owner = &modules[target_module];
            let Some(target_index) = owner.recipe_index(&last.node) else {
                let mut diagnostic = Diagnostic::error(format!("unknown recipe `{}`", last.node))
                    .with_label(last.span, "no such recipe");
                let child = owner.children.iter().find(|c| modules[**c].name == last.node);
                let candidates =
                    owner.recipes.iter().map(|r| r.name.as_str()).chain(owner.aliases.iter().map(|a| a.name.as_str()));
                if let Some(child) = child {
                    let example = modules[*child].recipes.first().map_or("recipe", |r| r.name.as_str());
                    diagnostic = diagnostic.with_help(format!(
                        "`{0}` is a module; name one of its recipes, like `{0}::{example}`",
                        last.node
                    ));
                } else if let Some(help) = self.did_you_mean(&last.node, candidates) {
                    diagnostic = diagnostic.with_help(help);
                }
                self.report(diagnostic);
                continue;
            };
            let target = &owner.recipes[target_index];
            if target.params_broken {
                // Its parameters are already in error; checking arguments
                // against them would only report the same mistake again.
                continue;
            }
            let Some(args) = self.dependency_args(dep, target, &all, scope, &locals, used) else { continue };
            deps.push(Dep {
                module: target_module,
                recipe: target_index,
                args,
                display: strip_parens(self.text(dep.span)).to_string(),
                span: dep.span,
            });
        }
        deps
    }

    /// Pair a dependency's arguments with the target's parameters.
    fn dependency_args(
        &mut self,
        dep: &ast::Dependency,
        target: &Recipe,
        names: &Names<'_>,
        scope: &ModuleScope<'_>,
        locals: &[Local],
        used: &mut HashSet<String>,
    ) -> Option<Vec<(usize, DepValue)>> {
        let mut bound: Vec<(usize, DepValue)> = Vec::new();
        let mut ok = true;
        let positionals: Vec<usize> = (0..target.params.len()).filter(|i| !target.params[*i].option).collect();
        let mut next_positional = 0;
        let mut args = dep.args.iter().peekable();
        while let Some(arg) = args.next() {
            let (index, value) = match arg {
                ast::DepArg::Value(expr) => {
                    let Some(index) = positionals.get(next_positional).copied() else {
                        let takes = match positionals.len() {
                            0 => "no positional arguments".to_string(),
                            1 => "1 positional argument".to_string(),
                            n => format!("{n} positional arguments"),
                        };
                        self.report(
                            Diagnostic::error(format!("too many arguments for `{}`", target.name))
                                .with_label(expr.span, "unexpected argument")
                                .with_note(format!("`{}` takes {takes}", target.name)),
                        );
                        ok = false;
                        continue;
                    };
                    if !target.params[index].ty.is_list() {
                        next_positional += 1;
                    }
                    (index, DepValue::Expr(expr.clone()))
                }
                ast::DepArg::Option { name, value, span } => {
                    let found = target.params.iter().position(|p| p.option && p.name == name.node);
                    let negated = name.node.strip_prefix("no-").and_then(|rest| {
                        target.params.iter().position(|p| p.option && p.ty.is_bool() && p.name == rest)
                    });
                    match (found, negated, value) {
                        (Some(index), _, Some(expr)) => (index, DepValue::Expr(expr.clone())),
                        (Some(index), _, None) if target.params[index].ty.is_bool() => {
                            (index, DepValue::Flag(true, *span))
                        }
                        (Some(index), _, None) => match args.next_if(|next| matches!(next, ast::DepArg::Value(_))) {
                            Some(ast::DepArg::Value(expr)) => (index, DepValue::Expr(expr.clone())),
                            _ => {
                                self.report(
                                    Diagnostic::error(format!(
                                        "option `--{}` of `{}` needs a value",
                                        name.node, target.name
                                    ))
                                    .with_label(*span, "no value follows")
                                    .with_help(format!("write `--{0} <value>` or `--{0}=<value>`", name.node)),
                                );
                                ok = false;
                                continue;
                            }
                        },
                        (None, Some(index), None) => (index, DepValue::Flag(false, *span)),
                        (None, Some(_), Some(expr)) => {
                            self.report(
                                Diagnostic::error(format!("`--{}` does not take a value", name.node))
                                    .with_label(expr.span, "unexpected value"),
                            );
                            ok = false;
                            continue;
                        }
                        (None, None, _) => {
                            let mut diagnostic =
                                Diagnostic::error(format!("recipe `{}` has no option `--{}`", target.name, name.node))
                                    .with_label(name.span, "unknown option");
                            let options = target.params.iter().filter(|p| p.option).map(|p| p.name.as_str());
                            if let Some(close) = self.closest(&name.node, options) {
                                diagnostic = diagnostic.with_help(format!("did you mean `--{close}`?"));
                            }
                            self.report(diagnostic);
                            ok = false;
                            continue;
                        }
                    }
                }
            };
            let param = &target.params[index];
            let span = match &value {
                DepValue::Expr(expr) => expr.span,
                DepValue::Flag(_, span) => *span,
            };
            if !param.ty.is_list() && bound.iter().any(|(i, _)| *i == index) {
                self.report(
                    Diagnostic::error(format!("`{}` of `{}` is given more than once", param.display(), target.name))
                        .with_label(span, "given again here"),
                );
                ok = false;
                continue;
            }
            if let DepValue::Expr(expr) = &value
                && let Const::Value(constant, false) = self.expression(expr, names, scope, locals, used)
                && let Err(problem) = check_argument(&param.ty, &constant)
            {
                self.report(
                    Diagnostic::error(format!(
                        "invalid value for `{}` of `{}`: {problem}",
                        param.display(),
                        target.name
                    ))
                    .with_label(expr.span, mismatch_label(&param.ty, &constant)),
                );
                ok = false;
            }
            bound.push((index, value));
        }
        let missing: Vec<String> = target
            .params
            .iter()
            .enumerate()
            .filter(|(index, param)| param.required && !bound.iter().any(|(i, _)| i == index))
            .map(|(_, param)| format!("`{}`", param.display()))
            .collect();
        if !missing.is_empty() {
            self.report(
                Diagnostic::error(format!("dependency `{}` is missing required {}", target.name, list_of(&missing)))
                    .with_label(dep.span, format!("needs {}", list_of(&missing)))
                    .with_help(format!("pass arguments in parentheses, like `({} ...)`", target.name)),
            );
            ok = false;
        }
        ok.then_some(bound)
    }

    fn dependency_cycles(&mut self, modules: &[Module]) {
        type Node = (usize, usize);
        #[derive(Clone, Copy)]
        enum State {
            Visiting,
            Done,
        }
        fn visit(
            node: Node,
            modules: &[Module],
            state: &mut HashMap<Node, State>,
            stack: &mut Vec<Node>,
            found: &mut Vec<Vec<Node>>,
        ) {
            state.insert(node, State::Visiting);
            stack.push(node);
            for dep in &modules[node.0].recipes[node.1].deps {
                let next = (dep.module, dep.recipe);
                match state.get(&next) {
                    Some(State::Done) => {}
                    Some(State::Visiting) => {
                        let start = stack.iter().position(|n| *n == next).unwrap_or(0);
                        found.push(stack[start..].to_vec());
                    }
                    None if stack.len() < MAX_WALK_DEPTH => visit(next, modules, state, stack, found),
                    None => {}
                }
            }
            stack.pop();
            state.insert(node, State::Done);
        }
        let mut state = HashMap::new();
        let mut found = Vec::new();
        for (m, module) in modules.iter().enumerate() {
            for r in 0..module.recipes.len() {
                if !state.contains_key(&(m, r)) {
                    visit((m, r), modules, &mut state, &mut Vec::new(), &mut found);
                }
            }
        }
        let name = |node: Node| {
            let module = &modules[node.0];
            let mut path = module.path.clone();
            path.push(module.recipes[node.1].name.clone());
            path.join("::")
        };
        for cycle in found {
            let mut chain: Vec<String> = cycle.iter().map(|n| format!("`{}`", name(*n))).collect();
            chain.push(chain[0].clone());
            let message = if cycle.len() == 1 {
                format!("recipe {} depends on itself", chain[0])
            } else {
                format!("dependency cycle: {}", chain.join(" -> "))
            };
            let mut diagnostic = Diagnostic::error(message);
            for (position, node) in cycle.iter().enumerate() {
                let next = cycle[(position + 1) % cycle.len()];
                let recipe = &modules[node.0].recipes[node.1];
                if let Some(dep) = recipe.deps.iter().find(|d| (d.module, d.recipe) == next) {
                    diagnostic =
                        diagnostic.with_label(dep.span, format!("`{}` depends on `{}`", name(*node), name(next)));
                }
            }
            self.report(diagnostic);
        }
    }

    fn unused_variables(&mut self, module: &Module, used: &HashSet<String>) {
        let by_name: HashMap<&str, &ast::Variable> =
            module.variables.iter().map(|v| (v.name.node.as_str(), v)).collect();
        // Follow uses through variable definitions.
        let mut live: HashSet<&str> = HashSet::new();
        let mut pending: Vec<&str> = module
            .variables
            .iter()
            .filter(|v| v.export || module.export_all || used.contains(&v.name.node))
            .map(|v| v.name.node.as_str())
            .collect();
        while let Some(name) = pending.pop() {
            if !live.insert(name) {
                continue;
            }
            let Some(variable) = by_name.get(name) else { continue };
            walk(&variable.value, &mut |e| {
                if let ExprKind::Var(reference) = &e.kind
                    && let Some(target) = by_name.get(reference.as_str())
                {
                    pending.push(&target.name.node);
                }
            });
        }
        // A variable from an imported file is shared with that file's other
        // importers; one of them not using it is no reason to warn.
        let own_file = self.sources.find(&module.file_path);
        for variable in &module.variables {
            let imported = own_file.is_some_and(|file| variable.name.span.file != file);
            if !imported && !live.contains(variable.name.node.as_str()) {
                self.report(
                    Diagnostic::warning(format!("variable `{}` is never used", variable.name.node))
                        .with_label(variable.name.span, "defined here")
                        .with_help("remove it, or `export` it to make it available to scripts"),
                );
            }
        }
    }
}

/// Parameters as locals without values, for load-time evaluation.
fn unbound_locals(params: &[ParamName]) -> Vec<Local> {
    params
        .iter()
        .map(|p| Local { name: p.name.clone(), value: None, secret: p.secret, option: false, negatable: false })
        .collect()
}

fn article(kind: &str) -> String {
    if kind.starts_with(['a', 'e', 'i', 'o', 'u']) { format!("an {kind}") } else { format!("a {kind}") }
}

/// A short label for a value that `ty` rejects, naming what is wrong
/// with it: "not an integer", "out of range", "not a list of paths", ...
fn mismatch_label(ty: &Type, value: &Value) -> String {
    let in_range = |unbounded: Type| unbounded.check(value).is_ok();
    match (ty, value) {
        (Type::List { item }, Value::List(items)) => match items.iter().find(|i| item.check(i).is_err()) {
            Some(bad) if mismatch_label(item, bad) == "out of range" => "an item is out of range".to_string(),
            _ => format!("not a list of {}", ty_plural(item)),
        },
        // In a dependency a single value may stand for one item.
        (Type::List { item }, scalar) if check_argument(ty, scalar).is_err() && item.check(scalar).is_err() => {
            mismatch_label(item, scalar)
        }
        (Type::List { .. }, _) => "not a list".to_string(),
        (Type::Int { .. }, _) if in_range(Type::Int { min: None, max: None }) => "out of range".to_string(),
        (Type::Float { .. }, _) if in_range(Type::Float { min: None, max: None }) => "out of range".to_string(),
        (other, _) => format!("not {}", other.describe()),
    }
}

fn ty_plural(ty: &Type) -> &'static str {
    match ty {
        Type::String => "strings",
        Type::Int { .. } => "integers",
        Type::Float { .. } => "numbers",
        Type::Bool => "booleans",
        Type::Path { .. } => "paths",
        Type::Secret => "secrets",
        Type::Enum { .. } | Type::Choices { .. } => "the allowed values",
        Type::List { .. } => "lists",
    }
}
