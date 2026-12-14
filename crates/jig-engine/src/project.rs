//! A loaded project: the checked form of every module, and the public API.

use crate::args::{self, ArgumentError};
use crate::check;
use crate::eval::{DotenvSpec, Globals, ModuleScope, Runtime};
use crate::exec::StdioMode;
use crate::load::{self, Overlay, ParseFn};
use crate::lower;
use crate::run;
use jig_model::ast::{self, Expr};
use jig_model::schema::{DefaultSchema, Example};
use jig_model::{CancelToken, Diagnostic, EventSink, Invocation, Schema, SourceMap, Span, StepStatus, Type};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Why a project could not be loaded.
#[derive(Debug)]
pub struct LoadError {
    /// The files read so far, for rendering the diagnostics.
    pub sources: SourceMap,
    /// At least one error; warnings may be mixed in.
    pub diagnostics: Vec<Diagnostic>,
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let errors: Vec<&Diagnostic> = self.diagnostics.iter().filter(|d| d.is_error()).collect();
        match errors.as_slice() {
            [] => f.write_str("the jigfile could not be loaded"),
            [only] => f.write_str(&only.message),
            [first, rest @ ..] => {
                let more = if rest.len() == 1 { "error" } else { "errors" };
                write!(f, "{} (and {} more {more})", first.message, rest.len())
            }
        }
    }
}

impl std::error::Error for LoadError {}

/// How to run an invocation.
#[derive(Clone, Debug)]
pub struct RunOptions {
    /// The directory jig was invoked from.
    pub invocation_dir: PathBuf,
    pub stdio: StdioMode,
    /// Render and report each step without running any script.
    pub dry_run: bool,
    pub cancel: CancelToken,
}

/// A jigfile and its modules, parsed and checked.
pub struct Project {
    pub(crate) schema: Schema,
    pub(crate) sources: SourceMap,
    pub(crate) warnings: Vec<Diagnostic>,
    /// The root module is first.
    pub(crate) modules: Vec<Module>,
    pub(crate) jigfile: PathBuf,
}

pub(crate) struct Module {
    pub name: String,
    pub path: Vec<String>,
    pub file_path: PathBuf,
    pub dir: PathBuf,
    pub doc: Option<String>,
    pub group: Option<String>,
    pub private: bool,
    pub shell: Vec<String>,
    pub dotenv: Option<DotenvSpec>,
    /// `set export`: every variable is exported to scripts.
    pub export_all: bool,
    pub variables: Vec<ast::Variable>,
    pub recipes: Vec<Recipe>,
    pub aliases: Vec<Alias>,
    /// Indices of child modules, in declaration order.
    pub children: Vec<usize>,
    /// Index of the `[default]` recipe.
    pub default_recipe: Option<usize>,
    /// Recipes by name and by alias.
    pub index: HashMap<String, usize>,
}

impl Module {
    /// Index of a recipe by name or alias.
    pub(crate) fn recipe_index(&self, name: &str) -> Option<usize> {
        self.index.get(name).copied()
    }

    pub(crate) fn scope<'a>(&'a self, globals: &'a Globals) -> ModuleScope<'a> {
        ModuleScope::new(globals, &self.dir, &self.shell, &self.variables, self.dotenv.as_ref())
    }
}

pub(crate) struct Alias {
    pub name: String,
    /// Index of the recipe in the same module.
    pub target: usize,
    /// `[private]`: usable, but never listed.
    pub private: bool,
}

pub(crate) struct Recipe {
    pub name: String,
    pub ast: ast::Recipe,
    /// Directory of the defining file.
    pub dir: PathBuf,
    pub params: Vec<Param>,
    pub deps: Vec<Dep>,
    pub doc: Option<String>,
    pub group: Option<String>,
    pub private: bool,
    /// `Some(None)` for a bare `[confirm]`, `Some(Some(message))` otherwise.
    pub confirm: Option<Option<Expr>>,
    pub examples: Vec<Example>,
    pub no_cd: bool,
    /// The parameter list itself has errors (only while loading).
    pub params_broken: bool,
}

pub(crate) struct Param {
    pub name: String,
    pub name_span: Span,
    /// Declared as `--name`.
    pub option: bool,
    pub short: Option<char>,
    pub ty: Type,
    /// The expression of a `choices(expr)` type (or list item type).
    pub choices: Option<Expr>,
    pub default: Option<Expr>,
    pub default_schema: Option<DefaultSchema>,
    pub required: bool,
    pub negatable: bool,
    pub env_name: String,
    pub doc: Option<String>,
}

impl Param {
    /// `--name` for an option, `name` for a positional.
    pub(crate) fn display(&self) -> String {
        if self.option { format!("--{}", self.name) } else { self.name.clone() }
    }
}

/// A resolved dependency.
pub(crate) struct Dep {
    pub module: usize,
    pub recipe: usize,
    /// Parameter index and the value to bind; a list parameter may repeat.
    pub args: Vec<(usize, DepValue)>,
    /// As written, without parentheses.
    pub display: String,
    pub span: Span,
}

pub(crate) enum DepValue {
    Expr(Expr),
    /// A flag given as `--name` (true) or `--no-name` (false).
    Flag(bool, Span),
}

/// Order diagnostics by file (in the order the files were loaded) and then
/// by position. Those without a place in the source come first.
fn in_source_order(diagnostics: &mut [Diagnostic]) {
    diagnostics.sort_by_key(|d| d.primary_span().map(|span| (span.file.0, span.start)));
}

impl Project {
    /// Load, parse and check the jigfile at `jigfile` and all its modules.
    pub fn load(jigfile: &Path) -> Result<Project, LoadError> {
        Project::load_with(jigfile, crate::parse_source, &Overlay::new())
    }

    /// [`Project::load`], with the texts in `overlay` read in place of the
    /// files they stand for: an editor's unsaved documents. Loading
    /// evaluates only constants, so it runs no command.
    pub fn load_overlaid(jigfile: &Path, overlay: &Overlay) -> Result<Project, LoadError> {
        Project::load_with(jigfile, crate::parse_source, overlay)
    }

    pub(crate) fn load_with(jigfile: &Path, parse: ParseFn, overlay: &Overlay) -> Result<Project, LoadError> {
        let jigfile = std::path::absolute(jigfile).unwrap_or_else(|_| jigfile.to_path_buf());
        let loaded = load::load(&jigfile, parse, overlay);
        let mut diagnostics = loaded.diagnostics;
        let sources = loaded.sources;
        if diagnostics.iter().any(Diagnostic::is_error) {
            in_source_order(&mut diagnostics);
            return Err(LoadError { sources, diagnostics });
        }
        let modules = check::analyze(loaded.modules, &sources, &jigfile, &mut diagnostics);
        in_source_order(&mut diagnostics);
        if diagnostics.iter().any(Diagnostic::is_error) {
            return Err(LoadError { sources, diagnostics });
        }
        let schema = lower::schema(&jigfile, &modules, &sources);
        Ok(Project { schema, sources, warnings: diagnostics, modules, jigfile })
    }

    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    pub fn sources(&self) -> &SourceMap {
        &self.sources
    }

    /// Problems that did not prevent loading.
    pub fn warnings(&self) -> &[Diagnostic] {
        &self.warnings
    }

    /// The values a parameter accepts, for completion and form controls:
    /// the members of an enum, the evaluated `choices(...)`, `true`/`false`
    /// for a bool, and nothing for any other type.
    pub fn choices(&self, recipe: &[String], param: &str, opts: &RunOptions) -> Result<Vec<String>, String> {
        run::choices(self, recipe, param, opts)
    }

    /// Validate the argument values supplied in `invocation`, without
    /// running anything: each value's type, the existence that a `path`
    /// parameter asks for (relative to `opts.invocation_dir`), membership
    /// for a `choices(...)` parameter, and that each name is a parameter of
    /// the recipe. An empty result means [`Project::run`] will accept them.
    ///
    /// Only what was supplied is looked at. Defaults are not evaluated and
    /// missing parameters are not reported; the one thing that may execute
    /// is the `choices(...)` expression of a supplied choices parameter.
    pub fn check_arguments(&self, invocation: &Invocation, opts: &RunOptions) -> Vec<ArgumentError> {
        args::check_arguments(self, invocation, opts)
    }

    /// The source text of a recipe, from its doc comment to the end of its body.
    pub fn recipe_source(&self, recipe: &[String]) -> Option<String> {
        let (module, index) = self.resolve(recipe)?;
        Some(lower::recipe_source(&self.modules[module].recipes[index], &self.sources))
    }

    /// Run a recipe with its dependencies, reporting through `sink`.
    /// `RunEvent::RunFinished` is always the last event and carries the
    /// returned status.
    pub fn run(&self, invocation: &Invocation, opts: &RunOptions, sink: &mut dyn EventSink) -> StepStatus {
        run::run(self, invocation, opts, sink)
    }

    /// The module at `path`; the empty path is the root.
    pub(crate) fn module(&self, path: &[String]) -> Option<usize> {
        let mut module = 0;
        for segment in path {
            module = *self.modules[module].children.iter().find(|c| self.modules[**c].name == *segment)?;
        }
        Some(module)
    }

    /// The recipe at `path` (the last segment may be an alias), or the
    /// `[default]` recipe when `path` names a module.
    pub(crate) fn resolve(&self, path: &[String]) -> Option<(usize, usize)> {
        if let Some((name, modules)) = path.split_last()
            && let Some(module) = self.module(modules)
            && let Some(recipe) = self.modules[module].recipe_index(name)
        {
            return Some((module, recipe));
        }
        let module = self.module(path)?;
        Some((module, self.modules[module].default_recipe?))
    }

    pub(crate) fn globals(&self, opts: Option<&RunOptions>) -> Globals {
        Globals {
            jigfile: self.jigfile.clone(),
            jigfile_dir: self.jigfile.parent().map(Path::to_path_buf).unwrap_or_default(),
            runtime: opts.map(|o| Runtime {
                invocation_dir: o.invocation_dir.clone(),
                stdio: o.stdio,
                cancel: o.cancel.clone(),
            }),
        }
    }
}
