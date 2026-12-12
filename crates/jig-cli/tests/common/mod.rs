//! Shared test support: a hand-built [`Schema`] mirroring `examples/demo`,
//! small builders for ad-hoc schemas, and a snapshot helper.
//!
//! The CLI crate cannot parse jigfiles (it does not depend on the syntax or
//! engine crates), so the demo is transcribed here. Keep it in step with
//! `examples/demo/*`.

#![allow(dead_code)]

use jig_cli::{Action, CliError, Context};
use jig_model::schema::{
    DefaultSchema, Example, ModuleSchema, ParamKind, ParamSchema, RecipeSchema, Schema, SourceLocation,
};
use jig_model::{PathKind, Type, Value};
use std::ffi::OsString;
use std::path::PathBuf;

pub const DEMO_DIR: &str = "/work/demo";

// --- types -----------------------------------------------------------------

pub fn int(min: Option<i64>, max: Option<i64>) -> Type {
    Type::Int { min, max }
}

pub fn float(min: Option<f64>, max: Option<f64>) -> Type {
    Type::Float { min, max }
}

pub fn one_of(values: &[&str]) -> Type {
    Type::Enum { values: values.iter().map(|v| v.to_string()).collect() }
}

pub fn list(item: Type) -> Type {
    Type::List { item: Box::new(item) }
}

pub fn path(must: PathKind) -> Type {
    Type::Path { must }
}

// --- parameters ------------------------------------------------------------

fn param(name: &str, kind: ParamKind, ty: Type) -> ParamSchema {
    let is_flag = kind != ParamKind::Positional && ty.is_bool();
    ParamSchema {
        name: name.to_string(),
        kind,
        ty,
        required: !is_flag,
        default: None,
        doc: None,
        negatable: false,
        env_name: name.replace('-', "_"),
    }
}

/// A positional parameter; required until given a default.
pub fn pos(name: &str, ty: Type) -> ParamSchema {
    param(name, ParamKind::Positional, ty)
}

/// A `--name` option; required until given a default (flags never are).
pub fn opt(name: &str, short: Option<char>, ty: Type) -> ParamSchema {
    param(name, ParamKind::Option { short }, ty)
}

/// A `--name` flag.
pub fn flag(name: &str) -> ParamSchema {
    opt(name, None, Type::Bool)
}

pub trait ParamExt {
    fn doc(self, doc: &str) -> Self;
    /// A constant default.
    fn default(self, source: &str, value: impl Into<Value>) -> Self;
    /// A default that is computed at run time.
    fn default_expr(self, source: &str) -> Self;
    /// An `env("NAME", ...)` default.
    fn default_env(self, source: &str, env: &str) -> Self;
}

impl ParamExt for ParamSchema {
    fn doc(mut self, doc: &str) -> Self {
        self.doc = Some(doc.to_string());
        self
    }

    fn default(mut self, source: &str, value: impl Into<Value>) -> Self {
        let value = value.into();
        self.negatable = self.is_flag() && value == Value::Bool(true);
        self.required = false;
        self.default = Some(DefaultSchema { source: source.to_string(), value: Some(value), env: None });
        self
    }

    fn default_expr(mut self, source: &str) -> Self {
        self.required = false;
        self.default = Some(DefaultSchema { source: source.to_string(), value: None, env: None });
        self
    }

    fn default_env(mut self, source: &str, env: &str) -> Self {
        self.required = false;
        self.default = Some(DefaultSchema { source: source.to_string(), value: None, env: Some(env.to_string()) });
        self
    }
}

// --- recipes and modules ---------------------------------------------------

pub fn recipe(name: &str, line: u32, params: Vec<ParamSchema>) -> RecipeSchema {
    RecipeSchema {
        name: name.to_string(),
        path: vec![name.to_string()],
        doc: None,
        group: None,
        private: false,
        aliases: Vec::new(),
        hidden_aliases: Vec::new(),
        params,
        examples: Vec::new(),
        dependencies: Vec::new(),
        confirm: false,
        source: SourceLocation { file: PathBuf::from(DEMO_DIR).join("jigfile"), line },
    }
}

pub trait RecipeExt {
    fn doc(self, doc: &str) -> Self;
    fn group(self, group: &str) -> Self;
    fn alias(self, alias: &str) -> Self;
    /// An alias marked `[private]`.
    fn hidden_alias(self, alias: &str) -> Self;
    fn example(self, command: &str, description: Option<&str>) -> Self;
    fn deps(self, deps: &[&str]) -> Self;
    fn confirm(self) -> Self;
    fn private(self) -> Self;
}

impl RecipeExt for RecipeSchema {
    fn doc(mut self, doc: &str) -> Self {
        self.doc = Some(doc.to_string());
        self
    }

    fn group(mut self, group: &str) -> Self {
        self.group = Some(group.to_string());
        self
    }

    fn alias(mut self, alias: &str) -> Self {
        self.aliases.push(alias.to_string());
        self
    }

    fn hidden_alias(mut self, alias: &str) -> Self {
        self.hidden_aliases.push(alias.to_string());
        self
    }

    fn example(mut self, command: &str, description: Option<&str>) -> Self {
        self.examples.push(Example { command: command.to_string(), description: description.map(str::to_string) });
        self
    }

    fn deps(mut self, deps: &[&str]) -> Self {
        self.dependencies = deps.iter().map(|d| d.to_string()).collect();
        self
    }

    fn confirm(mut self) -> Self {
        self.confirm = true;
        self
    }

    fn private(mut self) -> Self {
        self.private = true;
        self
    }
}

/// A module. Paths of the recipes and modules inside it are fixed up to
/// sit below `name`, and recipes are marked as defined in `file`.
pub fn module(
    name: &str,
    file: &str,
    doc: Option<&str>,
    recipes: Vec<RecipeSchema>,
    modules: Vec<ModuleSchema>,
) -> ModuleSchema {
    fn nest(module: &mut ModuleSchema, parent: &[String]) {
        module.path = parent.iter().cloned().chain((!module.name.is_empty()).then(|| module.name.clone())).collect();
        for recipe in &mut module.recipes {
            recipe.path = module.path.iter().cloned().chain([recipe.name.clone()]).collect();
        }
        let path = module.path.clone();
        module.modules.iter_mut().for_each(|child| nest(child, &path));
    }
    let source = PathBuf::from(DEMO_DIR).join(file);
    let mut module = ModuleSchema {
        name: name.to_string(),
        path: Vec::new(),
        doc: doc.map(str::to_string),
        group: None,
        private: false,
        source: source.clone(),
        default_recipe: None,
        recipes,
        modules,
    };
    module.recipes.iter_mut().for_each(|r| r.source.file = source.clone());
    nest(&mut module, &[]);
    module
}

pub fn schema(root: ModuleSchema) -> Schema {
    Schema { jigfile: root.source.clone(), root }
}

// --- the demo --------------------------------------------------------------

/// `examples/demo`, transcribed.
pub fn demo() -> Schema {
    let envs = ["dev", "staging", "prod"];

    let db = module(
        "db",
        "db.jig",
        Some("Database tasks"),
        vec![
            recipe(
                "migrate",
                7,
                vec![
                    pos("target", Type::String).default("\"latest\"", "latest").doc("Migration to stop at"),
                    opt("env", Some('e'), one_of(&envs)).default("\"dev\"", "dev").doc("Target environment"),
                    flag("dry-run").doc("Print SQL without executing"),
                ],
            )
            .doc("Apply pending migrations")
            .example("jig db migrate --env staging --dry-run", None),
            recipe("rollback", 15, vec![opt("steps", Some('n'), int(Some(1), None)).default("1", 1)])
                .doc("Roll back the most recent migrations"),
            recipe("seed", 19, vec![pos("files", list(path(PathKind::Any)))]).doc("Load seed data").deps(&["migrate"]),
            recipe("shell", 23, vec![]).doc("Open a database shell"),
        ],
        vec![],
    );

    let mut docker = module(
        "docker",
        "containers.jig",
        Some("Container image tasks"),
        vec![
            recipe(
                "build",
                4,
                vec![
                    opt("tag", Some('t'), Type::String).default("\"latest\"", "latest"),
                    flag("no-cache").default("false", false),
                ],
            )
            .doc("Build the image"),
            recipe("push", 8, vec![opt("tag", Some('t'), Type::String).default("\"latest\"", "latest")])
                .doc("Push the image")
                .deps(&["build --tag tag"]),
        ],
        vec![],
    );
    docker.group = Some("deploy".to_string());

    let recipes = vec![
        recipe(
            "build",
            20,
            vec![flag("release"), opt("target", None, one_of(&["linux", "macos", "windows"])).default_expr("os()")],
        )
        .doc("Compile the project")
        .group("build")
        .alias("b")
        // Not in `examples/demo`: here so that every snapshot also proves
        // that a private alias is never shown.
        .hidden_alias("bld"),
        recipe(
            "test",
            29,
            vec![
                pos("filter", Type::String).default("\"\"", "").doc("Only run tests matching this"),
                opt("jobs", Some('j'), int(Some(1), Some(64))).default_expr("num_cpus()").doc("Parallel test threads"),
                flag("nocapture").doc("Show test output"),
                flag("color").default("true", true).doc("Colour the test output"),
            ],
        )
        .doc("Run the test suite\n\nTests run in parallel. Pass a filter to run a subset.")
        .group("build")
        .example("jig test parser --jobs 4", None)
        .example("jig test --nocapture", Some("Show output from passing tests"))
        .deps(&["build"]),
        recipe(
            "deploy",
            41,
            vec![
                pos("env", one_of(&envs)).doc("Target environment"),
                opt("branch", Some('b'), Type::Choices { source: "`printf 'main\\ndevelop\\n'`".to_string() })
                    .default("\"main\"", "main")
                    .doc("Branch to deploy"),
                opt("replicas", Some('r'), int(Some(1), Some(16))).default("2", 2).doc("Instances to run"),
                opt("ratio", None, float(Some(0.0), Some(1.0))).default("0.5", 0.5).doc("Share of traffic to shift"),
                opt("tag", Some('t'), list(Type::String))
                    .default("[]", Value::List(vec![]))
                    .doc("Extra image tags (repeatable)"),
                opt("config", Some('c'), path(PathKind::Any))
                    .default("\"deploy.toml\"", "deploy.toml")
                    .doc("Deployment config"),
                opt("token", None, Type::Secret)
                    .default_env("env(\"DEPLOY_TOKEN\", \"\")", "DEPLOY_TOKEN")
                    .doc("API token"),
                flag("dry-run").doc("Print the plan, change nothing"),
            ],
        )
        .doc("Deploy a release to an environment")
        .group("deploy")
        .confirm()
        .example("jig deploy prod --replicas 4 --dry-run", None)
        .deps(&["build --release", "test"]),
        recipe(
            "fmt",
            56,
            vec![pos("files", list(path(PathKind::Any))).default("[\".\"]", Value::List(vec![".".into()]))],
        )
        .doc("Format source files"),
        recipe("greet", 60, vec![pos("name", Type::String).default("\"world\"", "world"), flag("shout")])
            .doc("Print a greeting, written in Python"),
        recipe("clean", 68, vec![]).doc("Remove build output").confirm(),
        recipe("_setup", 72, vec![]).private(),
        recipe("check", 77, vec![]).doc("Everything needed before a release").deps(&["build", "test"]),
    ];
    let mut root = module("", "jigfile", None, recipes, vec![db, docker]);
    root.default_recipe = Some("check".to_string());
    schema(root)
}

/// The demo without its `[default]` recipe, so that bare `jig` shows the overview.
pub fn demo_without_default() -> Schema {
    let mut schema = demo();
    schema.root.default_recipe = None;
    schema
}

// --- running the parser ----------------------------------------------------

/// A plain context of the given width whose working directory is the demo's.
pub fn ctx(width: usize) -> Context {
    Context { cwd: Some(PathBuf::from(DEMO_DIR)), ..Context::plain(width) }
}

pub fn colored_ctx(width: usize) -> Context {
    Context { cwd: Some(PathBuf::from(DEMO_DIR)), ..Context::colored(width) }
}

/// Split a command line on spaces into argv. `jig` is expected first.
pub fn argv(line: &str) -> Vec<OsString> {
    line.split_whitespace().map(OsString::from).collect()
}

pub fn parse_with(schema: Option<&Schema>, line: &str, ctx: &Context) -> Result<Action, CliError> {
    jig_cli::parse(&argv(line), schema, ctx)
}

/// Width for tests that look for a phrase and must not trip over wrapping.
pub const WIDE: usize = 200;

/// Parse against the demo, without colour and (in effect) without wrapping.
pub fn parse(line: &str) -> Result<Action, CliError> {
    parse_with(Some(&demo()), line, &ctx(WIDE))
}

/// The text of a `Print` action.
pub fn printed(result: Result<Action, CliError>) -> String {
    match result {
        Ok(Action::Print(text)) => text,
        other => panic!("expected printed output, got {other:?}"),
    }
}

/// The rendered message of an error.
pub fn failed(result: Result<Action, CliError>) -> CliError {
    match result {
        Err(err) => err,
        Ok(action) => panic!("expected an error, got {action:?}"),
    }
}

// --- snapshots -------------------------------------------------------------

/// Compare `actual` with `tests/snapshots/<name>.txt`.
///
/// Run with `UPDATE_SNAPSHOTS=1` to rewrite the files, then review the diff:
/// these are the reference for how jig's output looks.
#[track_caller]
pub fn snapshot(name: &str, actual: &str) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots").join(format!("{name}.txt"));
    if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
        std::fs::write(&path, actual).unwrap_or_else(|e| panic!("cannot write {}: {e}", path.display()));
        return;
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("missing snapshot {}; run with UPDATE_SNAPSHOTS=1", path.display()));
    if expected != actual {
        panic!(
            "snapshot `{name}` differs\n--- expected ({})\n{expected}\n--- actual\n{actual}\n--- end\n\
             Run with UPDATE_SNAPSHOTS=1 to accept, then review the diff.",
            path.display()
        );
    }
}

/// Every line fits in `width` columns and none ends in whitespace.
#[track_caller]
pub fn assert_tidy(text: &str, width: usize) {
    for line in text.lines() {
        assert_eq!(line.trim_end(), line, "trailing whitespace in {line:?}");
        let columns = unicode_width::UnicodeWidthStr::width(line);
        assert!(columns <= width, "line is {columns} columns, wider than {width}: {line:?}");
    }
}
