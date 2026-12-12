//! Argument parsing: every parameter kind and type, the split between
//! jig's options and a recipe's, modules, aliases, and structured errors.

mod common;

use common::*;
use jig_cli::{Action, CliErrorKind, ColorChoice, EarlyArgs, RunFlags, early_args};
use jig_model::schema::Schema;
use jig_model::{Invocation, PathKind, Type, Value};
use std::path::PathBuf;

/// Parse against the demo and expect a run.
fn run(line: &str) -> (Invocation, RunFlags) {
    run_with(&demo(), line)
}

fn run_with(schema: &Schema, line: &str) -> (Invocation, RunFlags) {
    match parse_with(Some(schema), line, &ctx(WIDE)) {
        Ok(Action::Run { invocation, flags }) => (invocation, flags),
        other => panic!("`{line}`: expected a run, got {other:?}"),
    }
}

/// The invocation `line` produces, compared with an expected one.
#[track_caller]
fn assert_runs(line: &str, expected: Invocation) {
    assert_eq!(run(line).0, expected, "`{line}`");
}

fn strs(items: &[&str]) -> Value {
    Value::List(items.iter().map(|s| Value::from(*s)).collect())
}

/// `extras`, under the name the routing tests use.
fn nested() -> Schema {
    extras()
}

/// A schema exercising types the demo does not.
fn extras() -> Schema {
    let recipes = vec![
        recipe(
            "add",
            1,
            vec![pos("amount", int(None, None)), opt("offset", Some('o'), int(None, None)).default("0", 0)],
        ),
        recipe(
            "scale",
            2,
            vec![pos("factor", float(Some(0.0), None)), pos("enabled", Type::Bool).default("true", true)],
        ),
        recipe(
            "publish",
            3,
            vec![
                opt("file", Some('f'), path(PathKind::File)),
                opt("name", None, Type::String),
                pos("channel", one_of(&["stable", "beta"])),
                pos("notes", list(Type::String)),
                flag("quiet"),
                opt("list", Some('l'), list(int(Some(1), None))).default("[]", Value::List(vec![])),
                opt("yes", Some('y'), Type::Bool),
                opt("color", None, Type::String).default("\"auto\"", "auto"),
                opt("dry-run", Some('n'), Type::Bool),
                opt("password", None, Type::Secret).default_env("env(\"PW\")", "PW"),
            ],
        ),
    ];
    let admin = module(
        "admin",
        "db/admin.jig",
        Some("Dangerous things"),
        vec![recipe("reset", 1, vec![flag("force")])],
        vec![],
    );
    let mut db = module("db", "db.jig", None, vec![recipe("status", 1, vec![flag("verbose")])], vec![admin]);
    db.default_recipe = Some("status".to_string());
    schema(module("", "jigfile", None, recipes, vec![db]))
}

// --- routing ---------------------------------------------------------------

#[test]
fn bare_jig_runs_the_default_recipe() {
    assert_runs("jig", Invocation::new(["check"]));
    let (_, flags) = run("jig -n");
    assert!(flags.dry_run);
}

#[test]
fn bare_jig_without_a_default_prints_the_overview() {
    let schema = demo_without_default();
    let text = printed(parse_with(Some(&schema), "jig", &ctx(WIDE)));
    assert!(text.starts_with("Usage: jig [OPTIONS] <RECIPE> [ARGS]..."), "{text}");
    assert!(text.contains("\nRecipes:\n"));
    assert!(text.contains("\nOptions:\n"));
}

#[test]
fn bare_module_runs_its_default_or_prints_its_overview() {
    let text = printed(parse("jig db"));
    assert!(text.starts_with("Database tasks\n\nUsage: jig db <RECIPE> [ARGS]...\n"), "{text}");

    let schema = extras();
    assert_eq!(run_with(&schema, "jig db").0, Invocation::new(["db", "status"]));
    let text = printed(parse_with(Some(&schema), "jig db admin", &ctx(WIDE)));
    assert!(text.contains("Usage: jig db admin <RECIPE> [ARGS]..."), "{text}");
}

#[test]
fn modules_nest() {
    assert_runs("jig db migrate", Invocation::new(["db", "migrate"]));
    assert_runs("jig docker build --no-cache", Invocation::new(["docker", "build"]).arg("no-cache", true));
    let schema = extras();
    assert_eq!(
        run_with(&schema, "jig db admin reset --force").0,
        Invocation::new(["db", "admin", "reset"]).arg("force", true)
    );
}

#[test]
fn aliases_resolve_to_the_canonical_path() {
    assert_runs("jig b --release", Invocation::new(["build"]).arg("release", true));
}

#[test]
fn double_colon_paths_are_the_same_as_words() {
    assert_runs("jig db::migrate", Invocation::new(["db", "migrate"]));
    assert_runs(
        "jig -n db::migrate 0042 --env staging",
        Invocation::new(["db", "migrate"]).arg("target", "0042").arg("env", "staging"),
    );
    assert_runs("jig docker::build --no-cache", Invocation::new(["docker", "build"]).arg("no-cache", true));
    let schema = nested();
    assert_eq!(
        run_with(&schema, "jig db::admin::reset --force").0,
        Invocation::new(["db", "admin", "reset"]).arg("force", true)
    );
    assert_eq!(run_with(&schema, "jig db::admin reset").0, Invocation::new(["db", "admin", "reset"]));
    assert_eq!(run_with(&schema, "jig db admin::reset").0, Invocation::new(["db", "admin", "reset"]));
    // A module on its own behaves as its name does.
    assert_eq!(run_with(&schema, "jig db::").0, Invocation::new(["db", "status"]));
    assert_eq!(printed(parse("jig db::")), printed(parse("jig db")));
    // Help, the list and `--help <path>` take the same spelling.
    assert_eq!(printed(parse("jig db::migrate --help")), printed(parse("jig db migrate --help")));
    assert_eq!(printed(parse("jig --help db::migrate")), printed(parse("jig db migrate --help")));
    assert_eq!(printed(parse("jig --list db::")), printed(parse("jig --list db")));
    // Only the target is split: arguments keep their colons.
    assert_runs("jig greet a::b", Invocation::new(["greet"]).arg("name", "a::b"));

    // Mistakes are reported where they are.
    let err = failed(parse("jig db::migrat"));
    assert_eq!(
        err.kind(),
        &CliErrorKind::UnknownRecipe {
            module: vec!["db".into()],
            name: "migrat".into(),
            suggestions: vec!["migrate".into()]
        }
    );
    let err = failed(parse("jig dbb::migrate"));
    assert!(
        matches!(err.kind(), CliErrorKind::UnknownRecipe { module, name, .. } if module.is_empty() && name == "dbb")
    );
    assert!(err.rendered().contains("a similar module exists: `db`"), "{err}");
    // Nothing is inside a recipe.
    let err = failed(parse("jig build::fast"));
    assert!(matches!(err.kind(), CliErrorKind::UnknownRecipe { name, .. } if name == "build::fast"), "{err}");
}

#[test]
fn hidden_aliases_run_but_are_never_shown() {
    // The fixture gives `build` the private alias `bld`.
    assert_runs("jig bld --release", Invocation::new(["build"]).arg("release", true));
    assert_eq!(printed(parse("jig bld --help")), printed(parse("jig build --help")));
    assert_eq!(printed(parse("jig --help bld")), printed(parse("jig build --help")));
    assert_eq!(parse("jig --show bld").unwrap(), Action::Show(vec!["build".into()]));
    assert_eq!(
        jig_cli::parse_recipe(&demo(), &["bld".to_string()], RunFlags::default(), &ctx(WIDE)).unwrap(),
        parse("jig build").unwrap()
    );
    for line in ["jig -h", "jig --help", "jig --list", "jig build -h", "jig build --help"] {
        let text = printed(parse(line));
        assert!(!text.contains("bld"), "`{line}` shows a hidden alias:\n{text}");
    }
    assert!(printed(parse("jig build --help")).contains("Alias: b\n"));
    // Not suggested for a near miss either, unless the public alias is as near.
    let err = failed(parse("jig bldd"));
    assert!(!err.rendered().contains("`bld`"), "{err}");
    // In the full clap tree it is an alias, but not a visible one.
    let cmd = jig_cli::clap_command(Some(&demo()));
    let build = cmd.find_subcommand("build").unwrap();
    assert_eq!(build.get_visible_aliases().collect::<Vec<_>>(), ["b"]);
    assert_eq!(build.get_all_aliases().collect::<Vec<_>>(), ["b", "bld"]);
}

#[test]
fn private_recipes_run_but_are_not_listed() {
    assert_runs("jig _setup", Invocation::new(["_setup"]));
    for line in ["jig --help", "jig --list"] {
        assert!(!printed(parse(line)).contains("_setup"), "`{line}` shows a private recipe");
    }
}

// --- parameter kinds -------------------------------------------------------

#[test]
fn defaults_are_left_to_the_engine() {
    assert_runs("jig greet", Invocation::new(["greet"]));
    assert_runs("jig deploy prod", Invocation::new(["deploy"]).arg("env", "prod"));
}

#[test]
fn options_long_short_and_attached() {
    let expected = Invocation::new(["deploy"]).arg("env", "prod").arg("replicas", 4i64);
    for line in [
        "jig deploy prod --replicas 4",
        "jig deploy prod --replicas=4",
        "jig deploy prod -r 4",
        "jig deploy prod -r4",
        "jig deploy prod -r=4",
    ] {
        assert_runs(line, expected.clone());
    }
}

#[test]
fn every_scalar_type_converts() {
    assert_runs(
        "jig deploy staging -b develop -r 16 --ratio 0.25 -c conf/prod.toml --token s3cr3t",
        Invocation::new(["deploy"])
            .arg("env", "staging")
            .arg("branch", "develop")
            .arg("replicas", 16i64)
            .arg("ratio", 0.25)
            .arg("config", "conf/prod.toml")
            .arg("token", "s3cr3t"),
    );
    let schema = extras();
    assert_eq!(
        run_with(&schema, "jig scale 2.5 false").0,
        Invocation::new(["scale"]).arg("factor", 2.5).arg("enabled", false)
    );
    assert_eq!(run_with(&schema, "jig scale 3").0, Invocation::new(["scale"]).arg("factor", 3.0));
}

#[test]
fn flags() {
    assert_runs("jig build --release", Invocation::new(["build"]).arg("release", true));
    assert_runs("jig build --release=true", Invocation::new(["build"]).arg("release", true));
    assert_runs("jig build --release=false", Invocation::new(["build"]).arg("release", false));
    assert_runs("jig build", Invocation::new(["build"]));
}

#[test]
fn negatable_flags() {
    let color = |value: bool| Invocation::new(["test"]).arg("color", value);
    assert_runs("jig test --no-color", color(false));
    assert_runs("jig test --color", color(true));
    assert_runs("jig test --color=false", color(false));
    assert_runs("jig test --no-color=false", color(true));
    assert_runs("jig test --color --no-color", color(false));
    assert_runs("jig test --no-color --color", color(true));
    // Only a flag that defaults to true gets a negation.
    let err = failed(parse("jig test --no-nocapture"));
    assert!(matches!(err.kind(), CliErrorKind::UnknownOption { .. }), "{err}");
    // A parameter literally called `no-...` is an ordinary flag.
    assert_runs("jig docker build --no-cache", Invocation::new(["docker", "build"]).arg("no-cache", true));
}

#[test]
fn repeated_scalars_keep_the_last_value() {
    assert_runs("jig deploy prod -r 2 -r 5", Invocation::new(["deploy"]).arg("env", "prod").arg("replicas", 5i64));
    assert_runs("jig build --release --release=false", Invocation::new(["build"]).arg("release", false));
}

#[test]
fn list_options_accumulate() {
    assert_runs(
        "jig deploy prod -t a --tag b -tc --tag=d",
        Invocation::new(["deploy"]).arg("env", "prod").arg("tag", strs(&["a", "b", "c", "d"])),
    );
    let schema = extras();
    let (invocation, _) = run_with(&schema, "jig publish --file f --name n stable note -l 1 -l 2");
    assert_eq!(invocation.args["list"], Value::List(vec![Value::Int(1), Value::Int(2)]));
}

#[test]
fn variadic_positionals() {
    assert_runs("jig fmt", Invocation::new(["fmt"]));
    assert_runs("jig fmt src", Invocation::new(["fmt"]).arg("files", strs(&["src"])));
    assert_runs("jig fmt a b c", Invocation::new(["fmt"]).arg("files", strs(&["a", "b", "c"])));
    assert_runs(
        "jig db seed one.sql two.sql",
        Invocation::new(["db", "seed"]).arg("files", strs(&["one.sql", "two.sql"])),
    );
}

#[test]
fn options_and_positionals_interleave() {
    let expected = Invocation::new(["deploy"]).arg("env", "prod").arg("replicas", 3i64).arg("dry-run", true);
    assert_runs("jig deploy --dry-run prod -r 3", expected.clone());
    assert_runs("jig deploy -r 3 --dry-run prod", expected.clone());
    assert_runs("jig deploy prod -r 3 --dry-run", expected);
    assert_runs(
        "jig test --jobs 4 parser --nocapture",
        Invocation::new(["test"]).arg("filter", "parser").arg("jobs", 4i64).arg("nocapture", true),
    );
    let schema = extras();
    assert_eq!(
        run_with(&schema, "jig publish beta one --name n two -f notes.md three").0,
        Invocation::new(["publish"])
            .arg("channel", "beta")
            .arg("notes", strs(&["one", "two", "three"]))
            .arg("name", "n")
            .arg("file", "notes.md")
    );
}

#[test]
fn double_dash_ends_option_parsing() {
    assert_runs("jig greet -- --shout", Invocation::new(["greet"]).arg("name", "--shout"));
    assert_runs("jig fmt -- -x --help", Invocation::new(["fmt"]).arg("files", strs(&["-x", "--help"])));
    assert_runs("jig fmt a -- b -c", Invocation::new(["fmt"]).arg("files", strs(&["a", "b", "-c"])));
    assert_runs("jig greet --shout -- bob", Invocation::new(["greet"]).arg("name", "bob").arg("shout", true));
}

#[test]
fn negative_numbers_are_values_for_numeric_parameters() {
    let schema = extras();
    assert_eq!(
        run_with(&schema, "jig add -5 --offset -3").0,
        Invocation::new(["add"]).arg("amount", -5i64).arg("offset", -3i64)
    );
    assert_eq!(
        run_with(&schema, "jig add -o -3 7").0,
        Invocation::new(["add"]).arg("amount", 7i64).arg("offset", -3i64)
    );
    // A string parameter does not take them without `--`.
    let err = failed(parse("jig greet -5"));
    assert_eq!(err.kind(), &CliErrorKind::UnexpectedArgument { recipe: vec!["greet".into()], argument: "-5".into() });
    assert!(err.rendered().contains("tip: to pass `-5` as a value, put it after `--`: `-- -5`"), "{err}");
}

#[test]
fn an_empty_value_is_a_value() {
    assert_runs("jig deploy prod --token=", Invocation::new(["deploy"]).arg("env", "prod").arg("token", ""));
}

// --- jig's options versus a recipe's ---------------------------------------

#[test]
fn global_flags_are_only_recognised_before_the_recipe() {
    let (invocation, flags) = run("jig -n deploy prod");
    assert_eq!(invocation, Invocation::new(["deploy"]).arg("env", "prod"));
    assert_eq!(flags, RunFlags { dry_run: true, ..RunFlags::default() });

    // The same spelling after the recipe name is the recipe's own option.
    let (invocation, flags) = run("jig deploy prod --dry-run");
    assert_eq!(invocation, Invocation::new(["deploy"]).arg("env", "prod").arg("dry-run", true));
    assert_eq!(flags, RunFlags::default());

    let (invocation, flags) = run("jig --dry-run deploy prod --dry-run");
    assert_eq!(invocation.args["dry-run"], Value::Bool(true));
    assert!(flags.dry_run);
}

#[test]
fn all_run_flags() {
    let (_, flags) = run("jig -n -x -q -y build");
    assert_eq!(flags, RunFlags { dry_run: true, trace: true, quiet: true, yes: true });
    let (_, flags) = run("jig -nxqy build");
    assert_eq!(flags, RunFlags { dry_run: true, trace: true, quiet: true, yes: true });
    let (_, flags) = run("jig --trace --yes build");
    assert_eq!(flags, RunFlags { trace: true, yes: true, ..RunFlags::default() });
}

#[test]
fn a_recipe_may_reuse_the_names_of_global_options() {
    // `-n` is `--steps` for `db rollback` and `--dry-run` for jig.
    let (invocation, flags) = run("jig db rollback -n 3");
    assert_eq!(invocation, Invocation::new(["db", "rollback"]).arg("steps", 3i64));
    assert!(!flags.dry_run);
    let (invocation, flags) = run("jig -n db rollback -n 3");
    assert_eq!(invocation.args["steps"], Value::Int(3));
    assert!(flags.dry_run);

    // `--color` of `test` is a flag; jig's takes a value.
    let (invocation, _) = run("jig --color never test --color");
    assert_eq!(invocation, Invocation::new(["test"]).arg("color", true));

    let schema = extras();
    let (invocation, flags) =
        run_with(&schema, "jig publish stable -f out.tar --name v1 --quiet -l 3 -y --color always -n note");
    assert_eq!(
        invocation,
        Invocation::new(["publish"])
            .arg("channel", "stable")
            .arg("notes", strs(&["note"]))
            .arg("file", "out.tar")
            .arg("name", "v1")
            .arg("quiet", true)
            .arg("list", Value::List(vec![Value::Int(3)]))
            .arg("yes", true)
            .arg("color", "always")
            .arg("dry-run", true)
    );
    assert_eq!(flags, RunFlags::default());
}

#[test]
fn a_global_option_after_the_recipe_is_explained() {
    let err = failed(parse("jig build --dry-run"));
    assert_eq!(
        err.kind(),
        &CliErrorKind::UnknownOption {
            recipe: Some(vec!["build".into()]),
            option: "--dry-run".into(),
            suggestion: None
        }
    );
    assert!(err.rendered().contains("goes before the recipe name: `jig --dry-run build`"), "{err}");

    let err = failed(parse("jig db --trace migrate"));
    assert!(err.rendered().contains("unexpected option `--trace` after module `db`"), "{err}");
    assert!(err.rendered().contains("goes before the module name: `jig --trace db migrate`"), "{err}");
}

#[test]
fn a_misplaced_option_is_moved_together_with_its_value() {
    let tip = |line: &str| {
        let rendered = failed(parse(line)).rendered().to_string();
        let start = rendered.find("tip: ").unwrap_or_else(|| panic!("no tip in {rendered}"));
        rendered[start..].lines().next().unwrap().to_string()
    };
    let moved = |line: &str| tip(line).rsplit_once(": ").unwrap().1.to_string();
    // jig's option after the recipe: the suggestion is the whole corrected line.
    assert_eq!(moved("jig build --file other.jig"), "`jig --file other.jig build`");
    assert_eq!(moved("jig build -f other.jig"), "`jig -f other.jig build`");
    assert_eq!(moved("jig build --file=other.jig"), "`jig --file=other.jig build`");
    assert_eq!(moved("jig greet --color always"), "`jig --color always greet`");
    assert_eq!(moved("jig build --release --trace"), "`jig --trace build --release`");
    assert_eq!(moved("jig build --port 80 --release"), "`jig --port 80 build --release`");
    assert_eq!(moved("jig build -x"), "`jig -x build`");
    // No value was given: its placeholder stands in.
    assert_eq!(moved("jig build --file"), "`jig --file <PATH> build`");
    assert_eq!(moved("jig build --file --release"), "`jig --file <PATH> build --release`");
    // After a module, likewise.
    assert_eq!(moved("jig db --file other.jig migrate 0042"), "`jig --file other.jig db migrate 0042`");
    assert_eq!(moved("jig db --quiet"), "`jig --quiet db`");
    assert_eq!(moved("jig db --show"), "`jig --show <RECIPE> db`");
    // A very long line is cut rather than repeated in full.
    let long = moved("jig build --trace one two three four five six seven eight nine ten eleven twelve");
    assert!(long.starts_with("`jig --trace build one two") && long.ends_with(" ...`") && long.len() < 80, "{long}");
    // Words that need quoting are quoted.
    let argv: Vec<std::ffi::OsString> = ["jig", "build", "--file", "my jigfile"].iter().map(Into::into).collect();
    let err = jig_cli::parse(&argv, Some(&demo()), &ctx(WIDE)).unwrap_err();
    assert!(err.rendered().contains("`jig --file 'my jigfile' build`"), "{err}");

    // A recipe's option before the recipe: it moves after the name with its value.
    assert_eq!(moved("jig --replicas 4 deploy prod"), "`jig deploy --replicas 4`");
    assert_eq!(moved("jig --replicas=4 deploy prod"), "`jig deploy --replicas=4`");
    assert_eq!(moved("jig --replicas deploy prod"), "`jig deploy --replicas <INT>`");
    assert_eq!(moved("jig --env prod db migrate"), "`jig db migrate --env prod`");
    assert_eq!(moved("jig --env prod db::migrate"), "`jig db migrate --env prod`");
}

#[test]
fn a_recipe_option_before_the_recipe_is_explained() {
    let err = failed(parse("jig --release build"));
    assert!(matches!(err.kind(), CliErrorKind::UnknownOption { recipe: None, .. }));
    assert!(
        err.rendered().contains("`--release` is an option of `build` and goes after its name: `jig build --release`")
    );

    let err = failed(parse("jig --relase build"));
    assert!(err.rendered().contains("`build` has a similar option, which goes after its name: `jig build --release`"));
}

// --- jig's own commands ----------------------------------------------------

#[test]
fn version() {
    let expected = format!("jig {}\n", ctx(WIDE).version);
    assert_eq!(printed(parse("jig --version")), expected);
    assert_eq!(printed(parse("jig -V")), expected);
    assert_eq!(printed(parse_with(None, "jig -V", &ctx(WIDE))), expected);
}

#[test]
fn list_dump_show_ui_completions_init() {
    assert!(printed(parse("jig --list")).contains("db migrate [TARGET]"));
    assert!(printed(parse("jig -l")).contains("docker push"));
    let db_only = printed(parse("jig --list db"));
    assert!(db_only.contains("db shell") && !db_only.contains("deploy"), "{db_only}");

    assert_eq!(parse("jig --dump").unwrap(), Action::Dump);
    assert_eq!(parse("jig --ui").unwrap(), Action::Ui { port: None, open: true });
    assert_eq!(parse("jig --ui --port 8080 --no-open").unwrap(), Action::Ui { port: Some(8080), open: false });
    assert_eq!(parse("jig --completions zsh").unwrap(), Action::Completions("zsh".into()));
    assert_eq!(parse("jig --init").unwrap(), Action::Init);
}

#[test]
fn show_takes_a_recipe_path_in_several_spellings() {
    assert_eq!(parse("jig --show deploy").unwrap(), Action::Show(vec!["deploy".into()]));
    assert_eq!(parse("jig --show b").unwrap(), Action::Show(vec!["build".into()]));
    for line in ["jig --show db::migrate", "jig --show db migrate", "jig --show db/migrate"] {
        assert_eq!(parse(line).unwrap(), Action::Show(vec!["db".into(), "migrate".into()]), "`{line}`");
    }
    let err = failed(parse("jig --show db::migrat"));
    assert!(matches!(err.kind(), CliErrorKind::UnknownRecipe { suggestions, .. } if suggestions == &["migrate"]));
    assert!(failed(parse("jig --show db")).rendered().contains("`db` is a module; `--show` takes a recipe"));
    assert!(failed(parse("jig --show")).rendered().contains("a value is required for `--show <RECIPE>`"));
}

#[test]
fn misuse_of_jigs_own_options() {
    let rendered = |line: &str| failed(parse(line)).rendered().to_string();
    assert!(rendered("jig --list --dump").contains("`--dump` cannot be used with `--list`"));
    assert!(rendered("jig --port 8080").contains("`--port` can only be used together with `--ui`"));
    assert!(rendered("jig --no-open build").contains("`--no-open` can only be used together with `--ui`"));
    assert!(rendered("jig --ui --port http").contains("invalid value for `--port <PORT>`: expected a port number"));
    assert!(rendered("jig --ui --port 0").contains("expected a port number from 1 to 65535, got `0`"));
    assert!(rendered("jig --dump build").contains("unexpected argument `build` after `--dump`"));
    assert!(rendered("jig --list=yes").contains("`--list` does not take a value"));
    assert!(rendered("jig --file").contains("a value is required for `--file <PATH>` but none was supplied"));
    assert!(rendered("jig --list build").contains("`build` is a recipe; `--list` takes a module"));
    assert!(rendered("jig --list dbb").contains("a similar module exists: `db`"));

    let err = failed(parse("jig --color sometimes build"));
    assert!(matches!(err.kind(), CliErrorKind::InvalidValue { recipe: None, param, .. } if param == "color"));
    let err = failed(parse("jig --color alway build"));
    assert!(err.rendered().contains("tip: did you mean `always`?"), "{err}");
    for line in ["jig --list --dump", "jig --bogus", "jig --color x"] {
        assert_eq!(failed(parse(line)).exit_code(), 2, "`{line}`");
    }
}

// --- help ------------------------------------------------------------------

#[test]
fn help_at_every_level() {
    let root_short = printed(parse("jig -h"));
    let root_long = printed(parse("jig --help"));
    assert!(root_short.contains("Print help (see more with `--help`)"));
    assert!(root_long.contains("Print help (see a summary with `-h`)"));
    assert!(root_long.len() > root_short.len());

    let module = printed(parse("jig db -h"));
    assert!(module.contains("Usage: jig db <RECIPE> [ARGS]..."));
    assert!(printed(parse("jig db --help")).contains("Defined in: db.jig"));

    let short = printed(parse("jig deploy -h"));
    let long = printed(parse("jig deploy --help"));
    assert!(short.contains("Usage: jig deploy [OPTIONS] <ENV>"));
    assert!(!short.contains("Examples:") && long.contains("Examples:"));
    assert!(long.contains("Defined in: jigfile:41"));
}

#[test]
fn help_wins_over_other_arguments_and_errors() {
    let long = printed(parse("jig deploy --help"));
    // No complaint about the missing <ENV>, nor about what else is there.
    assert_eq!(printed(parse("jig deploy prod --help")), long);
    assert_eq!(printed(parse("jig deploy --bogus --help")), long);
    assert_eq!(printed(parse("jig deploy --replicas 99 --help")), long);
    assert_eq!(printed(parse("jig --help deploy")), long);
    assert_eq!(printed(parse("jig --help db migrate")), printed(parse("jig db migrate --help")));
    assert_eq!(printed(parse("jig -h db")), printed(parse("jig db -h")));
    // Clustered with another short flag.
    let schema = extras();
    assert_eq!(
        printed(parse_with(Some(&schema), "jig publish -yh", &ctx(WIDE))),
        printed(parse_with(Some(&schema), "jig publish -h", &ctx(WIDE)))
    );
    // Help also beats jig's other commands, and mistakes among its options.
    assert_eq!(printed(parse("jig --list --help")), printed(parse("jig --help")));
    assert_eq!(printed(parse("jig --bogus --help")), printed(parse("jig --help")));
    assert_eq!(printed(parse("jig --color bogus -h")), printed(parse("jig -h")));
    // But not when the `--help` belongs to a recipe further along.
    assert!(matches!(
        failed(parse("jig --bogus build --help")).kind(),
        CliErrorKind::UnknownOption { recipe: None, .. }
    ));
}

#[test]
fn help_after_double_dash_is_a_value() {
    assert_runs("jig greet -- --help", Invocation::new(["greet"]).arg("name", "--help"));
    assert_runs("jig greet -- -h", Invocation::new(["greet"]).arg("name", "-h"));
}

// --- without a jigfile -----------------------------------------------------

#[test]
fn without_a_schema_only_standalone_commands_work() {
    let none = |line: &str| parse_with(None, line, &ctx(WIDE));
    let help = printed(none("jig --help"));
    assert!(help.contains("Usage: jig [OPTIONS] <RECIPE> [ARGS]..."));
    assert!(help.contains("No jigfile is loaded"));
    assert!(printed(none("jig -h")).contains("--init"));
    assert_eq!(none("jig --init").unwrap(), Action::Init);
    assert_eq!(none("jig --completions fish").unwrap(), Action::Completions("fish".into()));

    for line in ["jig", "jig build", "jig --list", "jig --dump", "jig --ui", "jig --show build", "jig --help build"] {
        let err = failed(none(line));
        assert_eq!(err.kind(), &CliErrorKind::NoJigfile, "`{line}`");
        assert_eq!(err.exit_code(), 1);
        assert!(err.rendered().starts_with("error: no jigfile found"), "{err}");
    }
    // Plain misuse is still reported as such.
    assert!(matches!(failed(none("jig --bogus")).kind(), CliErrorKind::UnknownOption { .. }));
}

// --- errors ----------------------------------------------------------------

#[test]
fn missing_arguments_are_reported_together_with_the_partial_invocation() {
    let err = failed(parse("jig -x deploy --replicas 3 --dry-run"));
    assert_eq!(
        err.kind(),
        &CliErrorKind::MissingArguments {
            recipe: vec!["deploy".into()],
            invocation: Invocation::new(["deploy"]).arg("replicas", 3i64).arg("dry-run", true),
            missing: vec!["env".into()],
            flags: RunFlags { trace: true, ..RunFlags::default() },
        }
    );
    assert_eq!(err.exit_code(), 2);

    let schema = extras();
    let err = failed(parse_with(Some(&schema), "jig publish --name v1", &ctx(WIDE)));
    match err.kind() {
        CliErrorKind::MissingArguments { recipe, invocation, missing, .. } => {
            assert_eq!(recipe, &["publish"]);
            assert_eq!(missing, &["file", "channel", "notes"]);
            assert_eq!(invocation, &Invocation::new(["publish"]).arg("name", "v1"));
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(
        err.rendered(),
        "\
error: the following required arguments were not provided:
  --file <FILE>
  <CHANNEL>
  <NOTES>...

Usage: jig publish [OPTIONS] --file <FILE> --name <STRING> <CHANNEL> <NOTES>...

For more information, try `jig publish --help`.
"
    );
    // A list with no default needs at least one value.
    let err = failed(parse("jig db seed"));
    assert!(matches!(err.kind(), CliErrorKind::MissingArguments { missing, .. } if missing == &["files"]));
}

#[test]
fn unknown_recipes_get_suggestions() {
    let err = failed(parse("jig biuld"));
    assert_eq!(
        err.kind(),
        &CliErrorKind::UnknownRecipe { module: vec![], name: "biuld".into(), suggestions: vec!["build".into()] }
    );
    let err = failed(parse("jig db migrat --env prod"));
    assert_eq!(
        err.kind(),
        &CliErrorKind::UnknownRecipe {
            module: vec!["db".into()],
            name: "migrat".into(),
            suggestions: vec!["migrate".into()]
        }
    );
    // A module can be the suggestion, and so can a recipe elsewhere.
    assert!(failed(parse("jig dokcer build")).rendered().contains("a similar module exists: `docker`"));
    assert!(
        failed(parse("jig migrate")).rendered().contains("module `db` has a recipe `migrate`: try `jig db migrate`")
    );
    assert!(
        failed(parse("jig db deploy")).rendered().contains("the root module has a recipe `deploy`: try `jig deploy`")
    );
    // Nothing close: point at the list.
    assert!(failed(parse("jig frobnicate")).rendered().contains("run `jig --list` to see every recipe"));
    // Private recipes are only suggested to someone who is clearly after one.
    assert!(!failed(parse("jig setup")).rendered().contains("_setup"));
    assert!(failed(parse("jig _setpu")).rendered().contains("a similar recipe exists: `_setup`"));
}

#[test]
fn unknown_options_get_suggestions() {
    let err = failed(parse("jig deploy prod --replcas 3"));
    assert_eq!(
        err.kind(),
        &CliErrorKind::UnknownOption {
            recipe: Some(vec!["deploy".into()]),
            option: "--replcas".into(),
            suggestion: Some("--replicas".into()),
        }
    );
    let err = failed(parse("jig test --no-colour"));
    assert!(matches!(err.kind(), CliErrorKind::UnknownOption { suggestion: Some(s), .. } if s == "--no-color"));
    let err = failed(parse("jig --dryrun build"));
    assert!(
        matches!(err.kind(), CliErrorKind::UnknownOption { recipe: None, suggestion: Some(s), .. } if s == "--dry-run")
    );
    let err = failed(parse("jig deploy prod -z"));
    assert!(matches!(err.kind(), CliErrorKind::UnknownOption { option, suggestion: None, .. } if option == "-z"));
    let err = failed(parse("jig deploy prod --replcas=3"));
    assert!(matches!(err.kind(), CliErrorKind::UnknownOption { option, .. } if option == "--replcas"));
}

#[test]
fn invalid_values_use_the_types_wording() {
    let invalid = |line: &str| match failed(parse(line)).kind().clone() {
        CliErrorKind::InvalidValue { param, value, reason, suggestion, .. } => (param, value, reason, suggestion),
        other => panic!("`{line}`: unexpected {other:?}"),
    };
    assert_eq!(
        invalid("jig deploy prod -r 17"),
        ("replicas".into(), "17".into(), "17 is not between 1 and 16".into(), None)
    );
    assert_eq!(
        invalid("jig deploy prod -r many"),
        ("replicas".into(), "many".into(), "expected an integer, got `many`".into(), None)
    );
    assert_eq!(
        invalid("jig deploy prod --ratio 1.5"),
        ("ratio".into(), "1.5".into(), "1.5 is not between 0.0 and 1.0".into(), None)
    );
    assert_eq!(
        invalid("jig deploy prod --ratio inf"),
        ("ratio".into(), "inf".into(), "expected a finite number, got `inf`".into(), None)
    );
    assert_eq!(
        invalid("jig build --release=maybe"),
        ("release".into(), "maybe".into(), "expected `true` or `false`, got `maybe`".into(), None)
    );
    assert_eq!(
        invalid("jig deploy stagin"),
        (
            "env".into(),
            "stagin".into(),
            "expected one of dev, staging, prod, got `stagin`".into(),
            Some("staging".into())
        )
    );
    assert_eq!(
        invalid("jig db migrate -e prd"),
        ("env".into(), "prd".into(), "expected one of dev, staging, prod, got `prd`".into(), Some("prod".into()))
    );
    assert_eq!(invalid("jig db rollback -n 0").2, "0 is less than the minimum 1");
    // The value after `--` is still checked against the type.
    assert_eq!(invalid("jig deploy -- --help").1, "--help");

    let err = failed(parse("jig deploy stagin"));
    assert!(err.rendered().contains("tip: did you mean `staging`?"), "{err}");
    // One bad element of a list is enough.
    let schema = extras();
    let err = failed(parse_with(Some(&schema), "jig publish -f f --name n beta x -l 2 -l 0", &ctx(WIDE)));
    assert!(err.rendered().contains("invalid value for `--list <INT>`: 0 is less than the minimum 1"), "{err}");
}

#[test]
fn a_missing_option_value_is_its_own_error() {
    let err = failed(parse("jig deploy prod --replicas"));
    assert_eq!(
        err.kind(),
        &CliErrorKind::MissingValue { recipe: Some(vec!["deploy".into()]), param: "replicas".into() }
    );
    assert!(err.rendered().starts_with("error: a value is required for `--replicas <INT>` but none was supplied\n"));
    let err = failed(parse("jig deploy prod -r --dry-run"));
    assert!(matches!(err.kind(), CliErrorKind::MissingValue { param, .. } if param == "replicas"));
    let err = failed(parse("jig db migrate --env"));
    assert!(err.rendered().contains("tip: possible values: `dev`, `staging`, `prod`"), "{err}");
}

#[test]
fn an_option_value_that_looks_like_an_option() {
    let err = failed(parse("jig docker build --tag -x"));
    assert_eq!(
        err.kind(),
        &CliErrorKind::MissingValue { recipe: Some(vec!["docker".into(), "build".into()]), param: "tag".into() }
    );
    assert_eq!(err.message(), "a value is required for `--tag <STRING>` but it is followed by `-x`");
    assert!(
        err.rendered().contains("tip: to give `--tag` a value that starts with `-`, attach it: `--tag=-x`"),
        "{err}"
    );
    assert_runs("jig docker build --tag=-x", Invocation::new(["docker", "build"]).arg("tag", "-x"));
    assert_runs("jig docker build -t=-x", Invocation::new(["docker", "build"]).arg("tag", "-x"));
}

#[test]
fn empty_jigfiles_and_modules_say_so() {
    let empty = schema(module("", "jigfile", None, vec![], vec![module("tools", "tools.jig", None, vec![], vec![])]));
    let root = printed(parse_with(Some(&empty), "jig", &ctx(WIDE)));
    assert!(root.contains("Modules:\n  tools  [0 recipes]\n"), "{root}");
    assert!(printed(parse_with(Some(&empty), "jig tools", &ctx(WIDE))).contains("\nThis module has no recipes.\n"));
    assert_eq!(printed(parse_with(Some(&empty), "jig --list", &ctx(WIDE))), "No recipes.\n");
    let nothing = schema(module("", "jigfile", None, vec![], vec![]));
    assert!(printed(parse_with(Some(&nothing), "jig", &ctx(WIDE))).contains("\nThis jigfile has no recipes yet.\n"));
}

#[test]
fn surplus_positionals_are_rejected() {
    let err = failed(parse("jig build extra"));
    assert_eq!(
        err.kind(),
        &CliErrorKind::UnexpectedArgument { recipe: vec!["build".into()], argument: "extra".into() }
    );
    assert!(err.rendered().contains("tip: `build` takes no positional arguments"), "{err}");
    assert!(failed(parse("jig deploy prod dev")).rendered().contains("`deploy` takes only one positional argument"));
    // The classic mistake of detaching a flag's value.
    let err = failed(parse("jig build --release false"));
    assert!(err.rendered().contains("tip: to give a flag a value, attach it with `=`: `--release=false`"), "{err}");
}

#[test]
fn engine_found_problems_read_like_usage_errors() {
    let demo = demo();
    let deploy = demo.recipe(&["deploy"]).unwrap();
    let ctx = ctx(80);
    let err = jig_cli::argument_error(
        deploy,
        "branch",
        "`feature` is not one of the allowed values",
        Some("expected one of main, develop"),
        &ctx,
    );
    assert_eq!(
        err.rendered(),
        "\
error: invalid value for `--branch <BRANCH>`: `feature` is not one of the
       allowed values

  tip: expected one of main, develop

Usage: jig deploy [OPTIONS] <ENV>

For more information, try `jig deploy --help`.
"
    );
    assert_eq!(err.exit_code(), 2);
    assert_eq!(
        err.kind(),
        &CliErrorKind::InvalidValue {
            recipe: Some(vec!["deploy".into()]),
            param: "branch".into(),
            value: String::new(),
            reason: "`feature` is not one of the allowed values".into(),
            suggestion: None,
        }
    );
    assert_eq!(err.message(), "invalid value for `--branch <BRANCH>`: `feature` is not one of the allowed values");

    // A positional is named as in the usage line; no help, no tip.
    let seed = demo.recipe(&["db", "seed"]).unwrap();
    let err = jig_cli::argument_error(seed, "files", "`missing.sql` does not exist", None, &ctx);
    assert_eq!(
        err.rendered(),
        "\
error: invalid value for `<FILES>...`: `missing.sql` does not exist

Usage: jig db seed <FILES>...

For more information, try `jig db seed --help`.
"
    );
    // The same shape as an error found while parsing.
    let parsed = failed(parse_with(Some(&demo), "jig deploy prod -r 40", &ctx));
    let reported = jig_cli::argument_error(deploy, "replicas", "40 is not between 1 and 16", None, &ctx);
    assert_eq!(parsed.rendered(), reported.rendered());
    // Colour marks the argument, as there.
    let coloured = jig_cli::argument_error(
        deploy,
        "config",
        "`x.toml` does not exist",
        Some("did you mean `deploy.toml`?"),
        &colored_ctx(80),
    );
    assert!(coloured.rendered().starts_with(
        "\x1b[1;31merror:\x1b[0m invalid value for `\x1b[1;33m--config <PATH>\x1b[0m`: `x.toml` does not exist\n"
    ));
    assert!(coloured.rendered().contains("  \x1b[1;32mtip:\x1b[0m did you mean `\x1b[1;32mdeploy.toml\x1b[0m`?\n"));
    // A name the recipe does not have is shown as given rather than dropped.
    let err = jig_cli::argument_error(deploy, "nope", "is wrong", None, &ctx);
    assert!(err.rendered().starts_with("error: invalid value for `nope`: is wrong\n"));
}

#[test]
fn several_engine_found_problems_are_listed_together() {
    let demo = demo();
    let deploy = demo.recipe(&["deploy"]).unwrap();
    let problems = vec![
        (
            "branch".to_string(),
            "`feature` is not one of the allowed values".to_string(),
            Some("expected one of main, develop".to_string()),
        ),
        ("config".to_string(), "`x.toml` does not exist".to_string(), None),
        ("env".to_string(), "is not deployable today".to_string(), Some("try `staging`".to_string())),
    ];
    let err = jig_cli::argument_errors(deploy, &problems, &ctx(80));
    assert_eq!(
        err.rendered(),
        "\
error: 3 arguments are not valid:
  --branch <BRANCH>  `feature` is not one of the allowed values
  --config <PATH>    `x.toml` does not exist
  <ENV>              is not deployable today

  tip: for `--branch <BRANCH>`: expected one of main, develop
  tip: for `<ENV>`: try `staging`

Usage: jig deploy [OPTIONS] <ENV>

For more information, try `jig deploy --help`.
"
    );
    assert!(matches!(err.kind(), CliErrorKind::InvalidValue { param, .. } if param == "branch"));
    assert_eq!(err.exit_code(), 2);
    // One problem is exactly the single form; none is still an error.
    let one = jig_cli::argument_errors(deploy, &problems[..1], &ctx(80));
    let single = jig_cli::argument_error(deploy, "branch", &problems[0].1, problems[0].2.as_deref(), &ctx(80));
    assert_eq!(one.rendered(), single.rendered());
    assert!(jig_cli::argument_errors(deploy, &[], &ctx(80)).rendered().starts_with("error: invalid arguments\n"));
}

// --- secrets ---------------------------------------------------------------

/// Recipes that take secrets: as an option (`hello`), as a positional
/// (`login`, also inside the module `auth`) and as a list (`sign`).
fn secretive() -> Schema {
    let hello = || {
        recipe(
            "hello",
            1,
            vec![
                opt("token", Some('t'), Type::Secret).default("\"\"", ""),
                opt("name", Some('n'), Type::String).default("\"x\"", "x"),
                flag("loud"),
                pos("greeting", Type::String).default("\"hi\"", "hi"),
            ],
        )
    };
    let login = || recipe("login", 2, vec![pos("user", Type::String), pos("key", Type::Secret), flag("remember")]);
    let sign = recipe("sign", 3, vec![opt("key", Some('k'), list(Type::Secret)), pos("files", list(Type::String))]);
    let auth = module("auth", "auth.jig", None, vec![login()], vec![]);
    schema(module("", "jigfile", None, vec![hello(), login(), sign], vec![auth]))
}

#[test]
fn a_secret_may_start_with_a_dash() {
    let schema = secretive();
    let token = |line: &str| run_with(&schema, line).0.args["token"].clone();
    assert_eq!(token("jig hello --token -----BEGIN-PRIVATE-KEY-----"), Value::from("-----BEGIN-PRIVATE-KEY-----"));
    assert_eq!(token("jig hello --token -nSECRETVALUE"), Value::from("-nSECRETVALUE"));
    assert_eq!(token("jig hello -t -abc"), Value::from("-abc"));
    assert_eq!(token("jig hello --token=-abc"), Value::from("-abc"));
    assert_eq!(token("jig hello -t=-abc"), Value::from("-abc"));
    assert_eq!(token("jig hello -t-abc"), Value::from("-abc"));
    assert_eq!(token("jig hello --token --loud"), Value::from("--loud"), "even what looks like an option");
    // The other arguments are unaffected.
    assert_eq!(
        run_with(&schema, "jig hello --token -x --loud -n bob hey").0,
        Invocation::new(["hello"]).arg("token", "-x").arg("loud", true).arg("name", "bob").arg("greeting", "hey")
    );
    // A secret positional, likewise; real options are still options.
    assert_eq!(
        run_with(&schema, "jig login bob -----BEGIN --remember").0,
        Invocation::new(["login"]).arg("user", "bob").arg("key", "-----BEGIN").arg("remember", true)
    );
    assert_eq!(
        run_with(&schema, "jig sign -k -a -k --b one two").0,
        Invocation::new(["sign"])
            .arg("key", Value::List(vec!["-a".into(), "--b".into()]))
            .arg("files", Value::List(vec!["one".into(), "two".into()]))
    );
    assert!(printed(parse_with(Some(&schema), "jig login --help", &ctx(WIDE))).contains("Usage: jig login"));
    // An ordinary option is as strict as before.
    let err = failed(parse_with(Some(&schema), "jig hello --name -x", &ctx(WIDE)));
    assert!(matches!(err.kind(), CliErrorKind::MissingValue { param, .. } if param == "name"), "{err}");
    // And with no value at all it is still an error.
    let err = failed(parse_with(Some(&schema), "jig hello --token", &ctx(WIDE)));
    assert!(matches!(err.kind(), CliErrorKind::MissingValue { param, .. } if param == "token"), "{err}");
}

#[test]
fn what_may_be_a_secret_is_never_repeated() {
    let schema = secretive();
    const S: &str = "S3CR3TVALUE";
    // Every line puts the secret somewhere and gets something wrong.
    let cases: &[(&str, &str)] = &[
        // jig's option after the recipe: the line is rebuilt, without the secret.
        ("jig hello --token S3CR3TVALUE --trace", "`jig --trace hello --token <SECRET>`"),
        ("jig hello --token=S3CR3TVALUE --trace", "`jig --trace hello --token=<SECRET>`"),
        ("jig hello -t S3CR3TVALUE --trace hey", "`jig --trace hello -t <SECRET> hey`"),
        ("jig hello -tS3CR3TVALUE --trace", "`jig --trace hello -t<SECRET>`"),
        ("jig hello -t=S3CR3TVALUE --trace", "`jig --trace hello -t=<SECRET>`"),
        (
            "jig hello --loud -n bob --token -S3CR3TVALUE --file x",
            "`jig --file x hello --loud -n bob --token <SECRET>`",
        ),
        ("jig login bob S3CR3TVALUE --trace", "`jig --trace login bob <SECRET>`"),
        // Here `--trace` itself is taken for the key, which may start with a dash.
        ("jig login bob --trace -- S3CR3TVALUE", "unexpected argument `<SECRET>` for recipe `login`"),
        ("jig sign -k S3CR3TVALUE -k S3CR3TVALUE2 --quiet a", "`jig --quiet sign -k <SECRET> -k <SECRET> a`"),
        // After a module.
        ("jig auth --trace login bob S3CR3TVALUE", "`jig --trace auth login bob <SECRET>`"),
        ("jig auth --file x login bob S3CR3TVALUE --remember", "`jig --file x auth login bob <SECRET> --remember`"),
        // The recipe's option before the recipe.
        ("jig --token S3CR3TVALUE hello", "`jig hello --token <SECRET>`"),
        ("jig --token=S3CR3TVALUE hello", "`jig hello --token=<SECRET>`"),
        // A word that cannot be placed.
        ("jig login bob S3CR3TVALUE extra", "unexpected argument `<SECRET>` for recipe `login`"),
        ("jig login bob extra S3CR3TVALUE", "unexpected argument `<SECRET>` for recipe `login`"),
        ("jig hello --name -S3CR3TVALUE", "a value is required for `--name <STRING>` but it is followed by `<SECRET>`"),
        ("jig hello --name -S3CR3TVALUE", "attach it: `--name=...`"),
        ("jig hello hey -----S3CR3TVALUE-----", "unexpected argument `<SECRET>` for recipe `hello`"),
        ("jig hello hey --S3CR3TVALUE=", "unexpected argument `<SECRET>` for recipe `hello`"),
        // A misspelt option: its name is shown, never what came with it.
        ("jig hello --tokn S3CR3TVALUE", "a similar option exists: `--token`"),
        ("jig hello --tokn=S3CR3TVALUE", "unknown option `--tokn` for recipe `hello`"),
        ("jig hello -zS3CR3TVALUE", "unknown option `-z` for recipe `hello`"),
        ("jig hello --verbos --token S3CR3TVALUE", "unknown option `--verbos` for recipe `hello`"),
        // With a secret positional, no unknown dash word is repeated at all.
        ("jig login bob key -zS3CR3TVALUE", "unexpected argument `<SECRET>` for recipe `login`"),
        ("jig login bob key --S3CR3TVALUE", "unexpected argument `<SECRET>` for recipe `login`"),
        ("jig hello --loud -S3CR3TVALUE", "it is not shown because the recipe takes a secret"),
    ];
    for (line, expected) in cases {
        let err = failed(parse_with(Some(&schema), line, &ctx(WIDE)));
        assert!(err.rendered().contains(expected), "`{line}`: expected {expected:?} in\n{err}");
        for text in [err.rendered().to_string(), err.message().to_string(), format!("{:?}", err.kind())] {
            assert!(!text.contains(S), "`{line}` repeats the secret:\n{text}");
        }
    }
    // The secret that was supplied correctly is in the invocation (it has
    // to be), but not in anything printed about a missing argument.
    let err = failed(parse_with(Some(&schema), "jig sign -k S3CR3TVALUE", &ctx(WIDE)));
    assert!(matches!(err.kind(), CliErrorKind::MissingArguments { missing, .. } if missing == &["files"]));
    assert!(!err.rendered().contains(S), "{err}");
    // Recipes without secrets say what they always said.
    let err = failed(parse("jig docker build --tag -x"));
    assert!(err.rendered().contains("but it is followed by `-x`") && err.rendered().contains("`--tag=-x`"), "{err}");
    let err = failed(parse("jig docker build --tag -xyz"));
    assert!(
        err.rendered().contains("but it is followed by `-xyz`") && err.rendered().contains("`--tag=-xyz`"),
        "{err}"
    );
    let err = failed(parse("jig docker build -xyz"));
    assert!(err.rendered().contains("unknown option `-x` for recipe `build`"), "{err}");
    let err = failed(parse("jig build --file my.jig extra"));
    assert!(err.rendered().contains("`jig --file my.jig build extra`"), "{err}");
}

#[cfg(unix)]
#[test]
fn arguments_that_are_not_utf8_are_errors_not_panics() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    let bad = OsString::from_vec(vec![b'a', 0xff, b'b']);
    let schema = demo();
    let ctx = ctx(WIDE);
    let argv = |words: &[&str], last: &OsString| -> Vec<OsString> {
        words.iter().map(OsString::from).chain([last.clone()]).collect()
    };
    let err = jig_cli::parse(&argv(&["jig", "greet"], &bad), Some(&schema), &ctx).unwrap_err();
    assert!(err.rendered().contains("not valid UTF-8"), "{err}");
    let err = jig_cli::parse(&argv(&["jig"], &bad), Some(&schema), &ctx).unwrap_err();
    assert!(matches!(err.kind(), CliErrorKind::UnknownRecipe { .. }), "{err}");
    let err = jig_cli::parse(&argv(&["jig", "--show"], &bad), Some(&schema), &ctx).unwrap_err();
    assert!(err.rendered().contains("not valid UTF-8"), "{err}");
    // A path may be anything.
    assert_eq!(early_args(&argv(&["jig", "--file"], &bad)).file, Some(PathBuf::from(bad)));
}

// --- the early scan --------------------------------------------------------

#[test]
fn early_args_finds_file_and_color() {
    let early = |line: &str| early_args(&argv(line));
    assert_eq!(early("jig"), EarlyArgs::default());
    assert_eq!(early("jig --file build.jig build").file, Some(PathBuf::from("build.jig")));
    assert_eq!(early("jig -f build.jig").file, Some(PathBuf::from("build.jig")));
    assert_eq!(early("jig -fbuild.jig").file, Some(PathBuf::from("build.jig")));
    assert_eq!(early("jig --file=build.jig").file, Some(PathBuf::from("build.jig")));
    assert_eq!(early("jig -nxf build.jig").file, Some(PathBuf::from("build.jig")));
    assert_eq!(early("jig --color always").color, ColorChoice::Always);
    assert_eq!(early("jig --color=never -f x").color, ColorChoice::Never);
    assert_eq!(early("jig --color sometimes").color, ColorChoice::Auto);
    assert_eq!(early("jig").color, ColorChoice::Auto);
}

#[test]
fn early_args_stops_at_the_recipe() {
    let early = |line: &str| early_args(&argv(line));
    // These belong to the recipe.
    let e = early("jig deploy --file other --color never --help");
    assert_eq!(e, EarlyArgs { has_target: true, ..EarlyArgs::default() });
    let e = early("jig --color always test --color");
    assert_eq!(e, EarlyArgs { color: ColorChoice::Always, has_target: true, ..EarlyArgs::default() });
    // Values of options are not mistaken for recipes.
    assert!(!early("jig --show deploy").has_target);
    assert!(!early("jig --ui --port 8080").has_target);
    assert!(early("jig --ui --port 8080 extra").has_target);
    assert!(early("jig -- build").has_target);
}

#[test]
fn early_args_knows_what_needs_no_jigfile() {
    let early = |line: &str| early_args(&argv(line));
    assert!(early("jig --help").standalone());
    assert!(early("jig -h").standalone());
    assert!(early("jig -nh").standalone());
    assert!(early("jig --version").standalone());
    assert!(early("jig -V").standalone());
    assert!(early("jig --init").standalone());
    assert!(early("jig --completions bash").standalone());
    assert!(!early("jig").standalone());
    assert!(!early("jig build").standalone());
    assert!(!early("jig --list").standalone());
    assert!(!early("jig --help build").standalone());
    assert!(!early("jig build --help").standalone());
    // Unknown options are skipped, never an error.
    assert!(early("jig --bogus --wat=1 -Z --help").help);
}

// --- the full clap tree ----------------------------------------------------

#[test]
fn the_full_clap_tree_is_well_formed() {
    jig_cli::clap_command(Some(&demo())).debug_assert();
    jig_cli::clap_command(Some(&extras())).debug_assert();
    jig_cli::clap_command(None).debug_assert();
    let cmd = jig_cli::clap_command(Some(&demo()));
    let names: Vec<&str> = cmd.get_subcommands().map(|c| c.get_name()).collect();
    assert_eq!(names, ["build", "test", "deploy", "fmt", "greet", "clean", "_setup", "check", "db", "docker"]);
    let build = cmd.find_subcommand("build").unwrap();
    assert_eq!(build.get_visible_aliases().collect::<Vec<_>>(), ["b"]);
    assert!(cmd.find_subcommand("_setup").unwrap().is_hide_set());
    assert!(cmd.find_subcommand("db").unwrap().find_subcommand("migrate").is_some());
}
