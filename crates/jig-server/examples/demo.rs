//! Try the web UI without the engine:
//!
//! ```text
//! cargo run -p jig-server --example demo [-- --port 8040 --no-open]
//! ```
//!
//! The schema is written by hand to mirror `examples/demo`, and recipes
//! "run" by printing plausible coloured output with delays:
//!
//! - `test` shows a `\r` progress bar and fails when its filter is `fail`;
//! - `db shell` always fails; `deploy` and `clean` ask for confirmation;
//! - every run can be cancelled.
//!
//! The UI is told about changes to the files in `examples/demo`, and the
//! jigfile counts as broken while `$TMPDIR/jig-demo-broken` exists (its
//! contents are the error), so the error banner can be tried too.

use jig_model::event::{StepId, Stream};
use jig_model::schema::{DefaultSchema, Example, ModuleSchema, ParamKind, ParamSchema, RecipeSchema, SourceLocation};
use jig_model::{CancelToken, ConfirmRequest, EventSink, Invocation, RunEvent, Schema, StepStatus, Type, Value};
use jig_server::{Backend, ServeOptions};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn demo_dir() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/demo");
    dir.canonicalize().unwrap_or(dir)
}

fn broken_flag() -> PathBuf {
    std::env::temp_dir().join("jig-demo-broken")
}

// ------------------------------------------------------------------ schema

struct P(ParamSchema);

impl P {
    fn new(name: &str, kind: ParamKind, ty: Type) -> Self {
        let required = !matches!(kind, ParamKind::Option { .. } if ty.is_bool());
        P(ParamSchema {
            name: name.into(),
            kind,
            ty,
            required,
            default: None,
            doc: None,
            negatable: false,
            env_name: name.replace('-', "_"),
        })
    }
    fn pos(name: &str, ty: Type) -> Self {
        P::new(name, ParamKind::Positional, ty)
    }
    fn opt(name: &str, short: Option<char>, ty: Type) -> Self {
        P::new(name, ParamKind::Option { short }, ty)
    }
    fn doc(mut self, doc: &str) -> Self {
        self.0.doc = Some(doc.into());
        self
    }
    /// A default whose value is known (a constant expression).
    fn default(mut self, source: &str, value: Value) -> Self {
        self.0.required = false;
        self.0.negatable = self.0.ty.is_bool() && value == Value::Bool(true) && !self.0.is_positional();
        self.0.default = Some(DefaultSchema { source: source.into(), value: Some(value), env: None });
        self
    }
    /// A default computed at run time.
    fn computed(mut self, source: &str, env: Option<&str>) -> Self {
        self.0.required = false;
        self.0.default = Some(DefaultSchema { source: source.into(), value: None, env: env.map(Into::into) });
        self
    }
}

fn enum_of(values: &[&str]) -> Type {
    Type::Enum { values: values.iter().map(|s| s.to_string()).collect() }
}

fn list_of(item: Type) -> Type {
    Type::List { item: Box::new(item) }
}

fn int(min: Option<i64>, max: Option<i64>) -> Type {
    Type::Int { min, max }
}

struct R(RecipeSchema);

impl R {
    fn new(path: &[&str], file: &str, line: u32, doc: &str) -> Self {
        R(RecipeSchema {
            name: path.last().unwrap_or(&"").to_string(),
            path: path.iter().map(|s| s.to_string()).collect(),
            doc: Some(doc.into()),
            group: None,
            private: false,
            aliases: vec![],
            hidden_aliases: Vec::new(),
            params: vec![],
            examples: vec![],
            dependencies: vec![],
            confirm: false,
            source: SourceLocation { file: demo_dir().join(file), line },
        })
    }
    fn group(mut self, g: &str) -> Self {
        self.0.group = Some(g.into());
        self
    }
    fn params(mut self, params: Vec<P>) -> Self {
        self.0.params = params.into_iter().map(|p| p.0).collect();
        self
    }
    fn deps(mut self, deps: &[&str]) -> Self {
        self.0.dependencies = deps.iter().map(|s| s.to_string()).collect();
        self
    }
    fn example(mut self, command: &str, description: Option<&str>) -> Self {
        self.0.examples.push(Example { command: command.into(), description: description.map(Into::into) });
        self
    }
    fn confirm(mut self) -> Self {
        self.0.confirm = true;
        self
    }
}

fn module(name: &str, file: &str, doc: &str, group: Option<&str>, recipes: Vec<R>) -> ModuleSchema {
    ModuleSchema {
        name: name.into(),
        path: if name.is_empty() { vec![] } else { vec![name.into()] },
        doc: Some(doc.into()),
        group: group.map(Into::into),
        private: false,
        source: demo_dir().join(file),
        default_recipe: None,
        recipes: recipes.into_iter().map(|r| r.0).collect(),
        modules: vec![],
    }
}

fn schema() -> Schema {
    let db = module(
        "db",
        "db.jig",
        "Database tasks",
        None,
        vec![
            R::new(&["db", "migrate"], "db.jig", 7, "Apply pending migrations")
                .example("jig db migrate --env staging --dry-run", None)
                .params(vec![
                    P::pos("target", Type::String).doc("Migration to stop at").default("\"latest\"", "latest".into()),
                    P::opt("env", Some('e'), enum_of(&["dev", "staging", "prod"]))
                        .doc("Target environment")
                        .default("\"dev\"", "dev".into()),
                    P::opt("dry-run", None, Type::Bool).doc("Print SQL without executing"),
                ]),
            R::new(&["db", "rollback"], "db.jig", 15, "Roll back the most recent migrations")
                .params(vec![P::opt("steps", Some('n'), int(Some(1), None)).default("1", Value::Int(1))]),
            R::new(&["db", "seed"], "db.jig", 19, "Load seed data")
                .deps(&["migrate"])
                .params(vec![P::pos("files", list_of(Type::Path { must: Default::default() }))]),
            R::new(&["db", "shell"], "db.jig", 23, "Open a database shell"),
        ],
    );
    let docker = module(
        "docker",
        "containers.jig",
        "Container image tasks",
        Some("deploy"),
        vec![
            R::new(&["docker", "build"], "containers.jig", 4, "Build the image").params(vec![
                P::opt("tag", Some('t'), Type::String).default("\"latest\"", "latest".into()),
                P::opt("no-cache", None, Type::Bool).default("false", Value::Bool(false)),
            ]),
            R::new(&["docker", "push"], "containers.jig", 8, "Push the image")
                .deps(&["build --tag tag"])
                .params(vec![P::opt("tag", Some('t'), Type::String).default("\"latest\"", "latest".into())]),
        ],
    );
    let mut build = R::new(&["build"], "jigfile", 19, "Compile the project").group("build").params(vec![
        P::opt("release", None, Type::Bool),
        P::opt("target", None, enum_of(&["linux", "macos", "windows"])).computed("os()", None),
    ]);
    build.0.aliases.push("b".into());
    let mut setup = R::new(&["_setup"], "jigfile", 74, "");
    setup.0.private = true;
    let mut root = module(
        "",
        "jigfile",
        "Demo jigfile exercising every language feature. Used as a test fixture.",
        None,
        vec![
            build,
            R::new(
                &["test"],
                "jigfile",
                30,
                "Run the test suite\n\nTests run in parallel. Pass a filter to run a subset.",
            )
            .group("build")
            .example("jig test parser --jobs 4", None)
            .example("jig test --nocapture", Some("Show output from passing tests"))
            .deps(&["build"])
            .params(vec![
                P::pos("filter", Type::String).doc("Only run tests matching this").default("\"\"", "".into()),
                P::opt("jobs", Some('j'), int(Some(1), Some(64)))
                    .doc("Parallel test threads")
                    .computed("num_cpus()", None),
                P::opt("nocapture", None, Type::Bool).doc("Show test output"),
                P::opt("color", None, Type::Bool).doc("Colour the test output").default("true", Value::Bool(true)),
            ]),
            R::new(&["deploy"], "jigfile", 45, "Deploy a release to an environment")
                .group("deploy")
                .confirm()
                .example("jig deploy prod --replicas 4 --dry-run", None)
                .deps(&["build --release", "test"])
                .params(vec![
                    P::pos("env", enum_of(&["dev", "staging", "prod"])).doc("Target environment"),
                    P::opt("branch", Some('b'), Type::Choices { source: "`printf 'main\\ndevelop\\n'`".into() })
                        .doc("Branch to deploy")
                        .default("\"main\"", "main".into()),
                    P::opt("replicas", Some('r'), int(Some(1), Some(16)))
                        .doc("Instances to run")
                        .default("2", Value::Int(2)),
                    P::opt("ratio", None, Type::Float { min: Some(0.0), max: Some(1.0) })
                        .doc("Share of traffic to shift")
                        .default("0.5", Value::Float(0.5)),
                    P::opt("tag", Some('t'), list_of(Type::String))
                        .doc("Extra image tags (repeatable)")
                        .default("[]", Value::List(vec![])),
                    P::opt("config", Some('c'), Type::Path { must: Default::default() })
                        .doc("Deployment config")
                        .default("\"deploy.toml\"", "deploy.toml".into()),
                    P::opt("token", None, Type::Secret)
                        .doc("API token")
                        .computed("env(\"DEPLOY_TOKEN\", \"\")", Some("DEPLOY_TOKEN")),
                    P::opt("dry-run", None, Type::Bool).doc("Print the plan, change nothing"),
                ]),
            R::new(&["fmt"], "jigfile", 59, "Format source files").params(vec![
                P::pos("files", list_of(Type::Path { must: Default::default() }))
                    .default("[\".\"]", Value::List(vec![".".into()])),
            ]),
            R::new(&["greet"], "jigfile", 63, "Print a greeting, written in Python").params(vec![
                P::pos("name", Type::String).default("\"world\"", "world".into()),
                P::opt("shout", None, Type::Bool),
            ]),
            R::new(&["clean"], "jigfile", 71, "Remove build output").confirm(),
            setup,
            R::new(&["check"], "jigfile", 79, "Everything needed before a release").deps(&["build", "test"]),
        ],
    );
    root.default_recipe = Some("check".into());
    root.modules = vec![db, docker];
    Schema { jigfile: demo_dir().join("jigfile"), root }
}

// ---------------------------------------------------------------- running

const RESET: &str = "\x1b[0m";
const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const RED: &str = "\x1b[31m";
const GREEN: &str = "\x1b[32m";
const YELLOW: &str = "\x1b[33m";
const BLUE: &str = "\x1b[34m";
const CYAN: &str = "\x1b[36m";

/// One simulated step: emits output with delays, honouring cancellation.
struct Step<'a> {
    sink: &'a mut dyn EventSink,
    cancel: &'a CancelToken,
    id: StepId,
}

impl Step<'_> {
    fn out(&mut self, text: &str) {
        self.sink.event(RunEvent::Output { step: self.id, stream: Stream::Stdout, data: text.into() });
    }
    fn err(&mut self, text: &str) {
        self.sink.event(RunEvent::Output { step: self.id, stream: Stream::Stderr, data: text.into() });
    }
    /// Sleep in small slices; Err when cancelled.
    fn wait(&self, ms: u64) -> Result<(), StepStatus> {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            if self.cancel.is_cancelled() {
                return Err(StepStatus::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }
}

fn arg<'a>(inv: &'a Invocation, name: &str) -> Option<&'a Value> {
    inv.args.get(name)
}

fn flag(inv: &Invocation, name: &str) -> bool {
    arg(inv, name).and_then(Value::as_bool).unwrap_or(false)
}

fn text(inv: &Invocation, name: &str, default: &str) -> String {
    arg(inv, name).map_or_else(|| default.to_string(), |v| v.to_string())
}

fn step_build(s: &mut Step, release: bool) -> Result<(), StepStatus> {
    let profile = if release { "release" } else { "dev" };
    for (krate, ms) in [("jig-model", 250), ("jig-syntax", 400), ("jig-engine", 500), ("jig", 300)] {
        s.out(&format!("{GREEN}{BOLD}   Compiling{RESET} {krate} v1.4.2\n"));
        s.wait(ms)?;
    }
    s.out(&format!("{GREEN}{BOLD}    Finished{RESET} `{profile}` profile [optimized] target(s) in 1.45s\n"));
    Ok(())
}

fn step_test(s: &mut Step, inv: &Invocation) -> Result<(), StepStatus> {
    let filter = text(inv, "filter", "");
    let jobs = text(inv, "jobs", "8");
    let color = arg(inv, "color").and_then(Value::as_bool).unwrap_or(true);
    let (g, r, x) = if color { (GREEN, RED, RESET) } else { ("", "", "") };
    s.out(&format!(
        "running 24 tests on {jobs} threads{}\n",
        if filter.is_empty() { String::new() } else { format!(" matching `{filter}`") }
    ));
    for i in 0..=20 {
        let bar = format!("[{}{}] {:>3}%", "#".repeat(i), " ".repeat(20 - i), i * 5);
        s.out(&format!("\r{DIM}{bar}{RESET}"));
        s.wait(120)?;
    }
    s.out("\r\x1b[K");
    if filter == "fail" {
        s.out(&format!("test parser::rejects_tabs ... {r}FAILED{x}\n"));
        s.err(&format!("\n{r}{BOLD}failures:{RESET}\n    parser::rejects_tabs: assertion `left == right` failed\n"));
        s.out(&format!("\ntest result: {r}FAILED{x}. 23 passed; 1 failed\n"));
        return Err(StepStatus::Failed { code: 101 });
    }
    for name in ["lexer::idents", "parser::recipes", "engine::deps", "cli::help"] {
        s.out(&format!("test {name} ... {g}ok{x}\n"));
    }
    if flag(inv, "nocapture") {
        s.out(&format!("{DIM}---- captured output ----\nhello from a passing test{RESET}\n"));
    }
    s.out(&format!("\ntest result: {g}ok{x}. 24 passed; 0 failed; finished in 2.61s\n"));
    Ok(())
}

fn step_body(s: &mut Step, inv: &Invocation) -> Result<(), StepStatus> {
    match inv.recipe.join(" ").as_str() {
        "build" | "b" => step_build(s, flag(inv, "release")),
        "test" => step_test(s, inv),
        "check" => {
            s.out(&format!("{GREEN}all checks passed{RESET}\n"));
            Ok(())
        }
        "deploy" => {
            let env = text(inv, "env", "dev");
            let branch = text(inv, "branch", "main");
            let replicas = text(inv, "replicas", "2");
            s.out(&format!("deploying to {BOLD}{env}{RESET} on {CYAN}{branch}{RESET} with {replicas} replicas\n"));
            if let Some(Value::List(tags)) = arg(inv, "tag") {
                for t in tags {
                    s.out(&format!("  tagging image as {YELLOW}{t}{RESET}\n"));
                }
            }
            if arg(inv, "token").is_some_and(|t| !t.is_unset()) {
                s.out("token supplied\n");
            }
            if flag(inv, "dry-run") {
                s.out(&format!("{YELLOW}dry run: nothing changed{RESET}\n"));
                return Ok(());
            }
            for i in 1..=replicas.parse::<u32>().unwrap_or(2) {
                s.wait(400)?;
                s.out(&format!("  replica {i} {GREEN}healthy{RESET}\n"));
            }
            Ok(())
        }
        "fmt" => {
            for f in arg(inv, "files").and_then(Value::as_list).unwrap_or(&[Value::Str(".".into())]) {
                s.out(&format!("formatting {f}\n"));
                s.wait(150)?;
            }
            Ok(())
        }
        "greet" => {
            let msg = format!("hello {}", text(inv, "name", "world"));
            s.out(&format!("{}\n", if flag(inv, "shout") { msg.to_uppercase() } else { msg }));
            Ok(())
        }
        "clean" => {
            s.out("removing out/linux\n");
            Ok(())
        }
        "db migrate" => {
            let env = text(inv, "env", "dev");
            let target = text(inv, "target", "latest");
            s.out(&format!("migrating postgres://localhost/demo to {target} ({env})\n"));
            for (i, name) in ["0001_init", "0002_users", "0003_index_emails"].iter().enumerate() {
                s.wait(300)?;
                if flag(inv, "dry-run") {
                    s.out(&format!("{DIM}-- {name}\nCREATE TABLE t{i} (id bigint primary key);{RESET}\n"));
                } else {
                    s.out(&format!("  {BLUE}applied{RESET} {name}\n"));
                }
            }
            Ok(())
        }
        "db rollback" => {
            let steps = text(inv, "steps", "1");
            s.out(&format!("rolling back {steps} step(s)\n"));
            Ok(())
        }
        "db seed" => {
            for f in arg(inv, "files").and_then(Value::as_list).unwrap_or(&[]) {
                s.out(&format!("seeding from {f}\n"));
                s.wait(200)?;
            }
            Ok(())
        }
        "db shell" => {
            s.wait(300)?;
            s.err(&format!(
                "{RED}psql: error:{RESET} connection to server at \"localhost\" (127.0.0.1), port 5432 failed: Connection refused\n"
            ));
            Err(StepStatus::Failed { code: 2 })
        }
        "docker build" | "docker push" => {
            let tag = text(inv, "tag", "latest");
            let verb = if inv.recipe[1] == "build" { "build" } else { "push" };
            s.out(&format!("docker {verb} -t registry.example.com/demo:{tag}\n"));
            for layer in 1..=4 {
                s.wait(200)?;
                s.out(&format!("{DIM}#{layer} DONE 0.{layer}s{RESET}\n"));
            }
            Ok(())
        }
        other => {
            s.out(&format!("(nothing to do for {other})\n"));
            Ok(())
        }
    }
}

/// Dependencies to run first, as invocations.
fn dependencies(inv: &Invocation) -> Vec<Invocation> {
    match inv.recipe.join(" ").as_str() {
        "deploy" => vec![Invocation::new(["build"]).arg("release", true), Invocation::new(["test"])],
        "test" => vec![Invocation::new(["build"])],
        "check" => vec![Invocation::new(["build"]), Invocation::new(["test"])],
        "db seed" => vec![Invocation::new(["db", "migrate"])],
        "docker push" => vec![Invocation::new(["docker", "build"]).arg("tag", text(inv, "tag", "latest"))],
        _ => vec![],
    }
}

struct Demo;

impl Backend for Demo {
    fn schema(&self) -> Result<Schema, String> {
        match std::fs::read_to_string(broken_flag()) {
            Ok(error) => Err(if error.trim().is_empty() {
                "error: expected `:` after the parameter list\n  --> jigfile:27:5\n   |\n27 | test(\n   |     ^".into()
            } else {
                error
            }),
            Err(_) => Ok(schema()),
        }
    }

    fn watch_paths(&self) -> Vec<PathBuf> {
        let dir = demo_dir();
        vec![dir.join("jigfile"), dir.join("db.jig"), dir.join("containers.jig"), broken_flag()]
    }

    fn choices(&self, recipe: &[String], param: &str, cancel: CancelToken) -> Result<Vec<String>, String> {
        // Pretend to run `printf ...`, stopping early when cancelled.
        for _ in 0..20 {
            if cancel.is_cancelled() {
                return Err("cancelled".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        match (recipe.join(" ").as_str(), param) {
            ("deploy", "branch") => Ok(vec!["main".into(), "develop".into(), "release/1.4".into()]),
            _ => Err(format!("`{param}` has no choices")),
        }
    }

    fn run(&self, invocation: &Invocation, sink: &mut dyn EventSink, cancel: CancelToken) -> StepStatus {
        let started = Instant::now();
        let schema = schema();
        let finish = |sink: &mut dyn EventSink, status: StepStatus| {
            sink.event(RunEvent::RunFinished {
                status: status.clone(),
                duration_ms: started.elapsed().as_millis() as u64,
            });
            status
        };
        let Some(recipe) = schema.recipe(&invocation.recipe) else {
            return finish(
                sink,
                StepStatus::Error { message: format!("unknown recipe `{}`", invocation.recipe.join(" ")) },
            );
        };
        if recipe.confirm {
            let message = match invocation.recipe.join(" ").as_str() {
                "deploy" => format!("Deploy 1.4.2 to {}?", text(invocation, "env", "dev")),
                _ => format!("Run `{}`?", invocation.recipe.join(" ")),
            };
            if !sink.confirm(&ConfirmRequest { recipe: invocation.recipe.clone(), message }) {
                return finish(sink, StepStatus::Error { message: "not confirmed".into() });
            }
        }
        let mut plan = dependencies(invocation);
        plan.push(invocation.clone());
        for (i, inv) in plan.iter().enumerate() {
            let id = StepId(i as u32);
            let script = format!("echo \"running {}\"", inv.recipe.join(" "));
            sink.event(RunEvent::StepStarted { step: id, recipe: inv.recipe.clone(), script, values: Vec::new() });
            let step_started = Instant::now();
            let mut step = Step { sink: &mut *sink, cancel: &cancel, id };
            let status = match step_body(&mut step, inv) {
                Ok(()) => StepStatus::Success,
                Err(status) => status,
            };
            let duration_ms = step_started.elapsed().as_millis() as u64;
            sink.event(RunEvent::StepFinished { step: id, status: status.clone(), duration_ms });
            if !status.is_success() {
                return finish(sink, status);
            }
        }
        finish(sink, StepStatus::Success)
    }
}

fn main() -> std::io::Result<()> {
    let mut options = ServeOptions { port: 0, open: true };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--port" => options.port = args.next().and_then(|p| p.parse().ok()).unwrap_or(0),
            "--no-open" => options.open = false,
            other => {
                eprintln!("demo: unknown argument `{other}` (expected --port N or --no-open)");
                std::process::exit(2);
            }
        }
    }
    jig_server::serve(Arc::new(Demo), options)
}
