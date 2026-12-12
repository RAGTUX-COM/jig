//! Lowering to the schema, checked against `examples/demo`.

mod common;

use common::{Fixture, project};
use jig_engine::Project;
use jig_model::schema::{DefaultSchema, Example, ParamKind, ParamSchema, RecipeSchema};
use jig_model::{PathKind, Type, Value};
use std::path::PathBuf;

fn demo_dir() -> PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/demo").canonicalize().unwrap()
}

fn demo() -> Project {
    Project::load(&demo_dir().join("jigfile"))
        .unwrap_or_else(|e| panic!("{}", common::render(&e.sources, &e.diagnostics)))
}

fn recipe<'a>(project: &'a Project, path: &[&str]) -> &'a RecipeSchema {
    project.schema().recipe(path).unwrap_or_else(|| panic!("no recipe {path:?}"))
}

fn param<'a>(recipe: &'a RecipeSchema, name: &str) -> &'a ParamSchema {
    recipe.param(name).unwrap_or_else(|| panic!("no parameter {name} in {}", recipe.name))
}

fn constant(source: &str, value: impl Into<Value>) -> Option<DefaultSchema> {
    Some(DefaultSchema { source: source.to_string(), value: Some(value.into()), env: None })
}

#[test]
fn root_module() {
    let project = demo();
    let schema = project.schema();
    assert_eq!(schema.jigfile, demo_dir().join("jigfile"));
    let root = &schema.root;
    assert_eq!(root.name, "");
    assert!(root.path.is_empty());
    assert_eq!(root.doc, None);
    assert_eq!(root.group, None);
    assert!(!root.private);
    assert_eq!(root.source, demo_dir().join("jigfile"));
    assert_eq!(root.default_recipe.as_deref(), Some("check"));
    assert_eq!(root.default().unwrap().name, "check");
    let names: Vec<&str> = root.recipes.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["build", "test", "deploy", "fmt", "greet", "clean", "_setup", "check"]);
    let modules: Vec<&str> = root.modules.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(modules, ["db", "docker"]);
    assert_eq!(schema.all_recipes().len(), 8 + 4 + 2);
}

#[test]
fn modules() {
    let project = demo();
    let schema = project.schema();
    let db = schema.module(&["db"]).unwrap();
    assert_eq!(db.name, "db");
    assert_eq!(db.path, ["db"]);
    assert_eq!(db.doc.as_deref(), Some("Database tasks"));
    assert_eq!(db.summary(), Some("Database tasks"));
    assert_eq!(db.group, None);
    assert!(!db.private);
    assert_eq!(db.source, demo_dir().join("db.jig"));
    assert_eq!(db.default_recipe, None);
    let names: Vec<&str> = db.recipes.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["migrate", "rollback", "seed", "shell"]);
    assert!(db.modules.is_empty());

    let docker = schema.module(&["docker"]).unwrap();
    assert_eq!(docker.doc.as_deref(), Some("Container image tasks"));
    assert_eq!(docker.group.as_deref(), Some("deploy"));
    assert_eq!(docker.source, demo_dir().join("containers.jig"));
    assert_eq!(docker.path, ["docker"]);
}

#[test]
fn build_recipe() {
    let project = demo();
    let build = recipe(&project, &["build"]);
    assert_eq!(build.path, ["build"]);
    assert_eq!(build.doc.as_deref(), Some("Compile the project"));
    assert_eq!(build.group.as_deref(), Some("build"));
    assert!(!build.private);
    assert!(!build.confirm);
    assert_eq!(build.aliases, ["b"]);
    assert!(build.examples.is_empty());
    assert!(build.dependencies.is_empty());
    assert_eq!(build.source.file, demo_dir().join("jigfile"));
    assert_eq!(build.source.line, 20);
    // The alias resolves to the same recipe.
    assert_eq!(project.schema().recipe(&["b"]).unwrap().name, "build");

    let release = param(build, "release");
    assert_eq!(release.kind, ParamKind::Option { short: None });
    assert_eq!(release.ty, Type::Bool);
    assert!(!release.required);
    assert_eq!(release.default, None);
    assert!(!release.negatable);
    assert!(release.is_flag());
    assert_eq!(release.env_name, "release");
    assert_eq!(release.doc, None);

    let target = param(build, "target");
    assert_eq!(target.ty, Type::Enum { values: vec!["linux".into(), "macos".into(), "windows".into()] });
    assert!(!target.required);
    let default = target.default.as_ref().unwrap();
    assert_eq!(default.source, "os()");
    assert_eq!(default.env, None);
    // `os()` is known without running anything; on other platforms the
    // value may not be one of the three and is then left out.
    if ["linux", "macos", "windows"].contains(&std::env::consts::OS) {
        assert_eq!(default.value, Some(Value::from(std::env::consts::OS)));
    }
}

#[test]
fn test_recipe() {
    let project = demo();
    let test = recipe(&project, &["test"]);
    assert_eq!(
        test.doc.as_deref(),
        Some("Run the test suite\n\nTests run in parallel. Pass a filter to run a subset.")
    );
    assert_eq!(test.summary(), Some("Run the test suite"));
    assert_eq!(
        test.examples,
        [
            Example { command: "jig test parser --jobs 4".into(), description: None },
            Example {
                command: "jig test --nocapture".into(),
                description: Some("Show output from passing tests".into())
            },
        ]
    );
    assert_eq!(test.dependencies, ["build"]);
    assert_eq!(test.source.line, 29);
    let names: Vec<&str> = test.params.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["filter", "jobs", "nocapture", "color"]);
    assert_eq!(test.positionals().count(), 1);
    assert_eq!(test.options().count(), 3);

    let filter = param(test, "filter");
    assert_eq!(filter.kind, ParamKind::Positional);
    assert_eq!(filter.ty, Type::String);
    assert!(!filter.required);
    assert_eq!(filter.default, constant("\"\"", ""));
    assert_eq!(filter.doc.as_deref(), Some("Only run tests matching this"));

    let jobs = param(test, "jobs");
    assert_eq!(jobs.kind, ParamKind::Option { short: Some('j') });
    assert_eq!(jobs.ty, Type::Int { min: Some(1), max: None });
    assert!(!jobs.required);
    assert_eq!(jobs.doc.as_deref(), Some("Parallel test threads"));
    let cpus = std::thread::available_parallelism().unwrap().get() as i64;
    // `num_cpus()` is known without running anything.
    assert_eq!(jobs.default, constant("num_cpus()", cpus));

    let nocapture = param(test, "nocapture");
    assert!(nocapture.is_flag());
    assert_eq!(nocapture.doc.as_deref(), Some("Show test output"));

    let color = param(test, "color");
    assert_eq!(color.ty, Type::Bool);
    assert_eq!(color.default, constant("true", true));
    assert!(color.negatable, "a flag defaulting to true accepts --no-color");
    assert!(!color.required);
    assert_eq!(color.doc.as_deref(), Some("Colour the test output"));
}

#[test]
fn deploy_recipe() {
    let project = demo();
    let deploy = recipe(&project, &["deploy"]);
    assert_eq!(deploy.doc.as_deref(), Some("Deploy a release to an environment"));
    assert_eq!(deploy.group.as_deref(), Some("deploy"));
    assert!(deploy.confirm);
    assert_eq!(
        deploy.examples,
        [Example { command: "jig deploy prod --replicas 4 --dry-run".into(), description: None }]
    );
    assert_eq!(deploy.dependencies, ["build --release", "test"]);
    assert_eq!(deploy.source.line, 41);
    let names: Vec<&str> = deploy.params.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["env", "branch", "replicas", "ratio", "tag", "config", "token", "dry-run"]);

    let env = param(deploy, "env");
    assert!(env.is_positional());
    assert_eq!(env.ty, Type::Enum { values: vec!["dev".into(), "staging".into(), "prod".into()] });
    assert!(env.required);
    assert_eq!(env.default, None);
    assert_eq!(env.doc.as_deref(), Some("Target environment"));

    let branch = param(deploy, "branch");
    assert_eq!(branch.short(), Some('b'));
    assert_eq!(branch.ty, Type::Choices { source: "`printf 'main\\ndevelop\\n'`".into() });
    assert_eq!(branch.default, constant("\"main\"", "main"));
    assert_eq!(branch.doc.as_deref(), Some("Branch to deploy"));

    let replicas = param(deploy, "replicas");
    assert_eq!(replicas.short(), Some('r'));
    assert_eq!(replicas.ty, Type::Int { min: Some(1), max: Some(16) });
    assert_eq!(replicas.default, constant("2", 2_i64));

    let ratio = param(deploy, "ratio");
    assert_eq!(ratio.ty, Type::Float { min: Some(0.0), max: Some(1.0) });
    assert_eq!(ratio.default, constant("0.5", 0.5));

    let tag = param(deploy, "tag");
    assert_eq!(tag.short(), Some('t'));
    assert_eq!(tag.ty, Type::List { item: Box::new(Type::String) });
    assert!(!tag.required);
    assert_eq!(tag.default, constant("[]", Value::List(vec![])));
    assert_eq!(tag.doc.as_deref(), Some("Extra image tags (repeatable)"));

    let config = param(deploy, "config");
    assert_eq!(config.ty, Type::Path { must: PathKind::Any });
    assert_eq!(config.default, constant("\"deploy.toml\"", "deploy.toml"));

    let token = param(deploy, "token");
    assert_eq!(token.ty, Type::Secret);
    assert!(!token.required);
    assert_eq!(
        token.default,
        Some(DefaultSchema {
            source: "env(\"DEPLOY_TOKEN\", \"\")".into(),
            value: None,
            env: Some("DEPLOY_TOKEN".into())
        })
    );
    assert_eq!(token.doc.as_deref(), Some("API token"));

    let dry_run = param(deploy, "dry-run");
    assert!(dry_run.is_flag());
    assert_eq!(dry_run.env_name, "dry_run");
    assert_eq!(dry_run.default, None);
    assert!(!dry_run.negatable);
    assert_eq!(dry_run.doc.as_deref(), Some("Print the plan, change nothing"));
}

#[test]
fn remaining_root_recipes() {
    let project = demo();
    let fmt = recipe(&project, &["fmt"]);
    let files = param(fmt, "files");
    assert!(files.is_positional());
    assert_eq!(files.ty, Type::List { item: Box::new(Type::Path { must: PathKind::Any }) });
    assert_eq!(files.default, constant("[\".\"]", Value::List(vec![Value::from(".")])));
    assert!(!files.required);

    let greet = recipe(&project, &["greet"]);
    assert_eq!(greet.doc.as_deref(), Some("Print a greeting, written in Python"));
    assert_eq!(param(greet, "name").default, constant("\"world\"", "world"));
    assert!(param(greet, "shout").is_flag());

    let clean = recipe(&project, &["clean"]);
    assert!(clean.confirm);
    assert!(clean.params.is_empty());

    let setup = recipe(&project, &["_setup"]);
    assert!(setup.private, "private recipes are in the schema, marked private");
    assert_eq!(setup.doc, None);

    let check = recipe(&project, &["check"]);
    assert_eq!(check.doc.as_deref(), Some("Everything needed before a release"));
    assert_eq!(check.dependencies, ["build", "test"]);
    assert!(!check.private);
}

#[test]
fn module_recipes() {
    let project = demo();
    let migrate = recipe(&project, &["db", "migrate"]);
    assert_eq!(migrate.path, ["db", "migrate"]);
    assert_eq!(migrate.doc.as_deref(), Some("Apply pending migrations"));
    assert_eq!(migrate.examples[0].command, "jig db migrate --env staging --dry-run");
    assert_eq!(migrate.source.file, demo_dir().join("db.jig"));
    assert_eq!(migrate.source.line, 7);
    assert_eq!(param(migrate, "target").default, constant("\"latest\"", "latest"));
    let env = param(migrate, "env");
    assert_eq!(env.short(), Some('e'));
    assert_eq!(env.default, constant("\"dev\"", "dev"));
    assert_eq!(env.doc.as_deref(), Some("Target environment"));

    let rollback = recipe(&project, &["db", "rollback"]);
    let steps = param(rollback, "steps");
    assert_eq!(steps.short(), Some('n'));
    assert_eq!(steps.ty, Type::Int { min: Some(1), max: None });
    assert_eq!(steps.default, constant("1", 1_i64));

    let seed = recipe(&project, &["db", "seed"]);
    assert_eq!(seed.dependencies, ["migrate"]);
    let files = param(seed, "files");
    assert!(files.required, "a list without a default needs at least one value");
    assert_eq!(files.default, None);

    let build = recipe(&project, &["docker", "build"]);
    assert_eq!(build.path, ["docker", "build"]);
    assert_eq!(build.source.file, demo_dir().join("containers.jig"));
    let no_cache = param(build, "no-cache");
    assert_eq!(no_cache.env_name, "no_cache");
    assert_eq!(no_cache.default, constant("false", false));
    assert!(!no_cache.negatable);

    let push = recipe(&project, &["docker", "push"]);
    assert_eq!(push.dependencies, ["build --tag tag"]);
}

#[test]
fn schema_serialises_to_json_and_back() {
    let project = demo();
    let json = serde_json::to_string(project.schema()).unwrap();
    let back: jig_model::Schema = serde_json::from_str(&json).unwrap();
    assert_eq!(&back, project.schema());
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    let deploy = &value["root"]["recipes"][2];
    assert_eq!(deploy["name"], "deploy");
    assert_eq!(deploy["params"][2]["kind"], "option");
    assert_eq!(deploy["params"][2]["short"], "r");
    assert_eq!(deploy["params"][2]["type"]["kind"], "int");
    assert_eq!(deploy["params"][2]["default"]["value"], 2);
    assert_eq!(deploy["params"][6]["default"]["env"], "DEPLOY_TOKEN");
    assert_eq!(deploy["params"][6]["default"]["value"], serde_json::Value::Null);
}

#[test]
fn recipe_source_is_verbatim() {
    let project = demo();
    let text = std::fs::read_to_string(demo_dir().join("jigfile")).unwrap();
    let section = |from: &str, to: &str| {
        let start = text.find(from).unwrap();
        let end = text[start..].find(to).map_or(text.len(), |offset| start + offset);
        format!("{}\n", text[start..end].trim_end())
    };
    let get = |path: &[&str]| project.recipe_source(&path.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap();

    assert_eq!(get(&["build"]), section("# Compile the project", "# Run the test suite"));
    assert_eq!(get(&["test"]), section("# Run the test suite", "# Deploy a release"));
    assert_eq!(get(&["deploy"]), section("# Deploy a release", "# Format source files"));
    assert_eq!(get(&["greet"]), section("# Print a greeting", "# Remove build output"));
    assert_eq!(get(&["_setup"]), "[private]\n_setup:\n    echo \"internal setup\"\n");
    assert_eq!(get(&["check"]), "# Everything needed before a release\n[default]\ncheck: build test\n");
    // Through an alias and inside a module.
    assert_eq!(get(&["b"]), get(&["build"]));
    assert_eq!(get(&["db", "shell"]), "# Open a database shell\nshell:\n    echo \"psql {{url}}\"\n");
    assert_eq!(
        get(&["docker", "push"]),
        "# Push the image\npush(--tag -t: string = \"latest\"): (build --tag tag)\n    echo \"docker push {{registry}}/demo:{{tag}}\"\n"
    );
    assert_eq!(project.recipe_source(&["nope".to_string()]), None);
    assert_eq!(project.recipe_source(&["db".to_string()]), None);
}

#[test]
fn recipe_source_edge_cases() {
    let fixture = project(concat!(
        "# not part of the doc\n",
        "\n",
        "# Doc line one\n",
        "# Doc line two\n",
        "[group(\"g\")]\n",
        "first(a, # trailing doc\n",
        "      b = \"x\"): other # after the header\n",
        "    echo one\n",
        "\n",
        "    echo two\n",
        "\n",
        "\n",
        "other:\n",
        "last:\n",
        "    echo end",
    ));
    let project = fixture.load();
    let get = |name: &str| project.recipe_source(&[name.to_string()]).unwrap();
    assert_eq!(
        get("first"),
        "# Doc line one\n# Doc line two\n[group(\"g\")]\nfirst(a, # trailing doc\n      b = \"x\"): other # after the header\n    echo one\n\n    echo two\n"
    );
    assert_eq!(get("other"), "other:\n");
    assert_eq!(get("last"), "last:\n    echo end\n");
}

#[test]
fn doc_attribute_overrides_the_comment() {
    let fixture = Fixture::new(&[
        (
            "jigfile",
            "# Comment doc\n[doc(\"Attribute doc\")]\nbuild:\n\n# Module comment\n[doc(\"Module attribute\")]\n[private]\nmod db\n\n# Only a comment\ntest:\n",
        ),
        ("db.jig", "a:\n"),
    ]);
    let project = fixture.load();
    assert_eq!(recipe(&project, &["build"]).doc.as_deref(), Some("Attribute doc"));
    assert_eq!(recipe(&project, &["test"]).doc.as_deref(), Some("Only a comment"));
    let db = project.schema().module(&["db"]).unwrap();
    assert_eq!(db.doc.as_deref(), Some("Module attribute"));
    assert!(db.private);
}

#[test]
fn defaults_in_the_schema() {
    let fixture = project(concat!(
        "base := \"out\"\n",
        "stamp := `date`\n",
        "r(\n",
        "    first = \"a\",\n",
        "    --constant: string = base / \"bin\",\n",
        "    --coerced: int = \"42\",\n",
        "    --from-env: string = env(\"JIG_HOME\"),\n",
        "    --from-env-or: string = env(\"JIG_HOME\", base),\n",
        "    --dynamic-env: string = env(first, \"x\"),\n",
        "    --tick: string = `git rev-parse HEAD`,\n",
        "    --via-variable: string = stamp,\n",
        "    --from-param: string = first + \"!\",\n",
        "    --where: string = invocation_dir(),\n",
        "    --exists: bool = path_exists(\"x\"),\n",
        "    --secret: secret = \"literal\",\n",
        "    --flag,\n",
        "    --on: bool = true,\n",
        "    --off: bool = false,\n",
        "    --maybe: bool = env(\"CI\", \"\") != \"\",\n",
        "    --required: int,\n",
        "    --list: [string],\n",
        "):\n",
    ));
    let project = fixture.load();
    let r = recipe(&project, &["r"]);
    let default = |name: &str| param(r, name).default.clone().unwrap();

    assert_eq!(
        default("constant"),
        DefaultSchema { source: "base / \"bin\"".into(), value: Some("out/bin".into()), env: None }
    );
    assert_eq!(default("coerced").value, Some(Value::Int(42)));
    assert_eq!(
        default("from-env"),
        DefaultSchema { source: "env(\"JIG_HOME\")".into(), value: None, env: Some("JIG_HOME".into()) }
    );
    assert_eq!(default("from-env-or").env.as_deref(), Some("JIG_HOME"));
    assert_eq!(default("from-env-or").value, None);
    // Only a literal name is reported.
    assert_eq!(default("dynamic-env").env, None);
    // Nothing is run or read to build the schema.
    for name in ["tick", "via-variable", "from-param", "where", "exists"] {
        assert_eq!(default(name).value, None, "{name}");
        assert_eq!(default(name).env, None, "{name}");
    }
    assert_eq!(default("tick").source, "`git rev-parse HEAD`");
    // A secret's default is never published as a value.
    assert_eq!(default("secret"), DefaultSchema { source: "\"literal\"".into(), value: None, env: None });

    let required: Vec<&str> = r.params.iter().filter(|p| p.required).map(|p| p.name.as_str()).collect();
    assert_eq!(required, ["required", "list"]);
    let negatable: Vec<&str> = r.params.iter().filter(|p| p.negatable).map(|p| p.name.as_str()).collect();
    assert_eq!(negatable, ["exists", "on", "maybe"], "true, or possibly true");
    assert_eq!(param(r, "flag").default, None);
    assert_eq!(param(r, "from-env-or").env_name, "from_env_or");
}

#[test]
fn types_in_the_schema() {
    let fixture = project(concat!(
        "r(\n",
        "    a,\n",
        "    --b,\n",
        "    --c: int(..9) = 1,\n",
        "    --d: float = 1.0,\n",
        "    --e: path(exists) = \"\",\n",
        "    --f: path(file) = \"\",\n",
        "    --g: path(dir) = \"\",\n",
        "    --h2: [\"x\" | \"y\"] = [],\n",
        "    --i: [choices([\"p\", \"q\"])] = [],\n",
        "    --j: [secret] = [],\n",
        "):\n",
    ));
    let project = fixture.load();
    let r = recipe(&project, &["r"]);
    let ty = |name: &str| param(r, name).ty.clone();
    assert_eq!(ty("a"), Type::String);
    assert_eq!(ty("b"), Type::Bool);
    assert_eq!(ty("c"), Type::Int { min: None, max: Some(9) });
    assert_eq!(ty("d"), Type::Float { min: None, max: None });
    assert_eq!(ty("e"), Type::Path { must: PathKind::Exists });
    assert_eq!(ty("f"), Type::Path { must: PathKind::File });
    assert_eq!(ty("g"), Type::Path { must: PathKind::Dir });
    assert_eq!(ty("h2"), Type::List { item: Box::new(Type::Enum { values: vec!["x".into(), "y".into()] }) });
    assert_eq!(ty("i"), Type::List { item: Box::new(Type::Choices { source: "[\"p\", \"q\"]".into() }) });
    assert_eq!(ty("j"), Type::List { item: Box::new(Type::Secret) });
    assert_eq!(ty("i").to_string(), "[choices([\"p\", \"q\"])]");
}

#[test]
fn aliases_and_privacy() {
    let fixture = Fixture::new(&[
        (
            "jigfile",
            "alias b := build\nalias compile := build\n[private]\nalias hidden := test\nbuild:\ntest:\n[private]\nmod internal\n",
        ),
        ("internal.jig", "[private]\nhelper:\nvisible:\n"),
    ]);
    let project = fixture.load();
    let build = recipe(&project, &["build"]);
    assert_eq!(build.aliases, ["b", "compile"]);
    assert!(build.hidden_aliases.is_empty());
    // A `[private]` alias is never listed, but it still resolves.
    let test = recipe(&project, &["test"]);
    assert!(test.aliases.is_empty());
    assert_eq!(test.hidden_aliases, ["hidden"]);
    assert_eq!(project.schema().recipe(&["hidden"]).unwrap().name, "test");
    assert_eq!(project.recipe_source(&["hidden".to_string()]), project.recipe_source(&["test".to_string()]));
    let internal = project.schema().module(&["internal"]).unwrap();
    assert!(internal.private);
    assert!(recipe(&project, &["internal", "helper"]).private);
    assert!(!recipe(&project, &["internal", "visible"]).private);
}

#[test]
fn dependencies_in_display_form() {
    let fixture = Fixture::new(&[
        (
            "jigfile",
            "mod db\nv := \"1\"\nbuild(target = \"x\", --release, --tag: [string] = []):\nship(env): build (build   \"arm\"  --release) (build --tag=v --tag env) db::migrate (db::migrate --steps 2)\n",
        ),
        ("db.jig", "migrate(--steps: int = 1):\n"),
    ]);
    let project = fixture.load();
    assert_eq!(
        recipe(&project, &["ship"]).dependencies,
        ["build", "build   \"arm\"  --release", "build --tag=v --tag env", "db::migrate", "db::migrate --steps 2"]
    );
}

#[test]
fn private_aliases_run_and_can_be_depended_on() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(concat!(
        "[private]\nalias t := test\nalias visible := test\n",
        "test:\n    echo testing\n",
        "all: t\n    echo all\n",
    ));
    let project = fixture.load();
    let test = recipe(&project, &["test"]);
    assert_eq!(
        (test.aliases.clone(), test.hidden_aliases.clone()),
        (vec!["visible".to_string()], vec!["t".to_string()])
    );
    assert_eq!(fixture.run("t").stdout(), "testing\n");
    assert_eq!(fixture.run("all").stdout(), "testing\nall\n");
    assert_eq!(recipe(&project, &["all"]).dependencies, ["t"]);
}

#[test]
fn only_the_attribute_makes_something_private() {
    // A leading underscore is a naming habit, not a rule of the language.
    let fixture = Fixture::new(&[
        ("jigfile", "_helper:\n[private]\nhidden:\nalias _a := _helper\nmod _internal\n"),
        ("_internal.jig", "x:\n"),
    ]);
    let project = fixture.load();
    assert!(!recipe(&project, &["_helper"]).private);
    assert!(recipe(&project, &["hidden"]).private);
    assert_eq!(recipe(&project, &["_helper"]).aliases, ["_a"]);
    assert!(!project.schema().module(&["_internal"]).unwrap().private);
}
