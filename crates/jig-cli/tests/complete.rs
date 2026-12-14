//! Shell completion: the pure `complete` function case by case, the
//! callback protocol, and the generated scripts run by real shells.

mod common;

use common::*;
use jig_cli::{Action, ChoiceResolver, CliErrorKind, Completions, Fallback, Shell, complete, early_args};
use jig_model::schema::Schema;
use jig_model::{PathKind, Type, Value};
use std::path::PathBuf;
use std::process::Command;

/// The demo's one `choices(...)` parameter is `deploy --branch`.
fn branches(recipe: &[String], param: &str) -> Result<Vec<String>, String> {
    match (recipe, param) {
        ([name], "branch") if name == "deploy" => Ok(vec!["main".into(), "develop".into()]),
        _ => Err(format!("no choices for {param}")),
    }
}

/// Split a command line into words. The last word is the one being
/// completed; a trailing space means it is still empty.
fn split(line: &str) -> (Vec<String>, usize) {
    let mut words: Vec<String> = line.split_whitespace().map(str::to_string).collect();
    if line.ends_with(' ') {
        words.push(String::new());
    }
    let current = words.len() - 1;
    (words, current)
}

fn complete_in(schema: Option<&Schema>, line: &str, choices: &ChoiceResolver) -> Completions {
    let (words, current) = split(line);
    complete(schema, &words, current, choices)
}

/// Complete `line` against the demo.
fn comp(line: &str) -> Completions {
    complete_in(Some(&demo()), line, &branches)
}

/// Just the candidate words.
fn values(line: &str) -> Vec<String> {
    let completions = comp(line);
    assert_eq!(completions.fallback, Fallback::None, "`{line}` unexpectedly falls back to the shell");
    completions.values().into_iter().map(str::to_string).collect()
}

fn description(line: &str, value: &str) -> Option<String> {
    comp(line)
        .candidates
        .into_iter()
        .find(|c| c.value == value)
        .unwrap_or_else(|| panic!("no `{value}` for `{line}`"))
        .description
}

const GLOBAL_LONGS: [&str; 18] = [
    "--file",
    "--dry-run",
    "--trace",
    "--quiet",
    "--yes",
    "--color",
    "--list",
    "--choose",
    "--show",
    "--dump",
    "--ui",
    "--port",
    "--no-open",
    "--lsp",
    "--completions",
    "--init",
    "--help",
    "--version",
];

// --- targets ---------------------------------------------------------------

#[test]
fn recipes_and_modules_at_the_root() {
    assert_eq!(values("jig "), ["build", "test", "deploy", "fmt", "greet", "clean", "check", "db", "docker"]);
    assert_eq!(values("jig d"), ["deploy", "db", "docker"]);
    assert_eq!(values("jig de"), ["deploy"]);
    assert_eq!(values("jig x"), [] as [&str; 0]);
    assert_eq!(description("jig ", "deploy").as_deref(), Some("Deploy a release to an environment"));
    assert_eq!(description("jig ", "db").as_deref(), Some("Database tasks"));
}

#[test]
fn aliases_appear_once_something_is_typed() {
    assert_eq!(values("jig b"), ["build", "b"]);
    assert_eq!(description("jig b", "b").as_deref(), Some("alias for build"));
    assert!(!values("jig ").contains(&"b".to_string()));
}

#[test]
fn private_recipes_only_when_nothing_public_matches() {
    assert!(!values("jig ").contains(&"_setup".to_string()));
    assert_eq!(values("jig _"), ["_setup"]);
    assert_eq!(values("jig _se"), ["_setup"]);
    // `c` matches public recipes, so a private one starting with c would stay hidden.
    let mut schema = demo();
    schema.root.recipes.iter_mut().find(|r| r.name == "_setup").unwrap().name = "cleanup-internal".into();
    assert_eq!(complete_in(Some(&schema), "jig cl", &branches).values(), ["clean"]);
    assert_eq!(complete_in(Some(&schema), "jig cleanu", &branches).values(), ["cleanup-internal"]);
}

#[test]
fn inside_modules() {
    assert_eq!(values("jig db "), ["migrate", "rollback", "seed", "shell"]);
    assert_eq!(values("jig db s"), ["seed", "shell"]);
    assert_eq!(values("jig docker "), ["build", "push"]);
    assert_eq!(values("jig db -"), ["--help", "-h"]);
    assert_eq!(values("jig db --he"), ["--help"]);
    // Not a module, not a recipe: nothing sensible to offer.
    assert_eq!(values("jig nope "), [] as [&str; 0]);
    assert_eq!(values("jig db nope "), [] as [&str; 0]);
    assert_eq!(values("jig db --help "), [] as [&str; 0]);
}

#[test]
fn hidden_aliases_follow_the_private_rule() {
    // `bld` is a private alias of `build`.
    assert_eq!(values("jig b"), ["build", "b"]);
    assert!(!values("jig ").contains(&"bld".to_string()));
    assert_eq!(values("jig bl"), ["bld"], "nothing public starts with `bl`");
    assert_eq!(description("jig bl", "bld").as_deref(), Some("alias for build"));
    // Once typed in full it is the recipe.
    assert_eq!(values("jig bld "), ["--release", "--target", "--help"]);
    assert_eq!(values("jig --show bl"), [] as [&str; 0]);
}

#[test]
fn double_colon_paths() {
    // `db::migrate` is `db migrate`, also while it is being typed.
    assert_eq!(values("jig db::"), ["db::migrate", "db::rollback", "db::seed", "db::shell"]);
    assert_eq!(values("jig db::s"), ["db::seed", "db::shell"]);
    assert_eq!(description("jig db::m", "db::migrate").as_deref(), Some("Apply pending migrations"));
    assert_eq!(values("jig db::migrate --env "), ["dev", "staging", "prod"]);
    assert_eq!(values("jig db::migrate --"), ["--env", "--dry-run", "--help"]);
    assert_eq!(values("jig --help db::"), ["db::migrate", "db::rollback", "db::seed", "db::shell"]);
    assert_eq!(values("jig nope::"), [] as [&str; 0]);
    assert_eq!(values("jig build::"), [] as [&str; 0], "nothing is inside a recipe");
    assert_eq!(values("jig db::migrate::x "), [] as [&str; 0]);
    // Bash has already split the word at the colons.
    assert_eq!(respond("bash 3 -- jig db :: s"), "none\nseed\nshell\n");
    assert_eq!(
        respond("zsh 1 -- jig db::s"),
        "none\ndb\\:\\:seed:Load seed data\ndb\\:\\:shell:Open a database shell\n"
    );
}

// --- jig's own options -----------------------------------------------------

#[test]
fn global_options_only_before_the_first_target() {
    assert_eq!(values("jig --"), GLOBAL_LONGS);
    let with_shorts = values("jig -");
    assert_eq!(with_shorts[..GLOBAL_LONGS.len()], GLOBAL_LONGS);
    assert_eq!(with_shorts[GLOBAL_LONGS.len()..], ["-f", "-n", "-x", "-q", "-y", "-l", "-h", "-V"]);
    assert_eq!(values("jig --co"), ["--color", "--completions"]);
    assert_eq!(values("jig -n"), ["-n"]);
    assert_eq!(
        description("jig --", "--dry-run").as_deref(),
        Some("Print each script instead of running it (backticks are still evaluated)")
    );
    // The callback entry point is not advertised.
    assert!(!values("jig --").iter().any(|v| v == "--complete"));
    // After a recipe the same spellings belong to the recipe.
    assert_eq!(values("jig build --d"), [] as [&str; 0]);
    assert_eq!(values("jig deploy prod --d"), ["--dry-run"]);
    assert_eq!(description("jig deploy prod --d", "--dry-run").as_deref(), Some("Print the plan, change nothing"));
}

#[test]
fn a_global_option_is_not_offered_twice() {
    assert_eq!(values("jig -n --d"), ["--dump"]);
    assert_eq!(values("jig --dry-run -x --tr"), [] as [&str; 0]);
    assert_eq!(values("jig -nx -"), {
        let mut rest: Vec<&str> =
            GLOBAL_LONGS.iter().copied().filter(|l| !matches!(*l, "--dry-run" | "--trace")).collect();
        rest.extend(["-f", "-q", "-y", "-l", "-h", "-V"]);
        rest
    });
}

#[test]
fn values_of_global_options() {
    assert_eq!(values("jig --color "), ["auto", "always", "never"]);
    assert_eq!(values("jig --color a"), ["auto", "always"]);
    assert_eq!(values("jig --color=al"), ["--color=always"]);
    assert_eq!(values("jig --completions "), ["bash", "zsh", "fish"]);
    assert_eq!(values("jig --completions=z"), ["--completions=zsh"]);
    assert_eq!(values("jig --port "), [] as [&str; 0]);
    assert_eq!(comp("jig --file ").fallback, Fallback::Files);
    assert_eq!(comp("jig -f ").fallback, Fallback::Files);
    assert_eq!(comp("jig -nf ").fallback, Fallback::Files);
    assert_eq!(comp("jig --file=oth").fallback, Fallback::Files);
    // Once the value is there, completion moves on.
    assert_eq!(values("jig --color always de"), ["deploy"]);
    assert_eq!(values("jig -f other.jig de"), ["deploy"]);
    assert_eq!(values("jig -fother.jig de"), ["deploy"]);
    assert_eq!(values("jig --file=other.jig -n de"), ["deploy"]);
}

#[test]
fn commands_shape_what_follows() {
    assert_eq!(values("jig --list "), ["db", "docker"]);
    assert_eq!(values("jig -l d"), ["db", "docker"]);
    assert_eq!(values("jig --help d"), ["deploy", "db", "docker"]);
    assert_eq!(values("jig --help db "), ["migrate", "rollback", "seed", "shell"]);
    assert_eq!(values("jig --help deploy "), [] as [&str; 0], "help takes a path, not arguments");
    let shown = values("jig --show ");
    assert_eq!(shown[..3], ["build", "test", "deploy"]);
    assert!(shown.contains(&"db::migrate".to_string()) && !shown.iter().any(|v| v.contains("_setup")));
    assert_eq!(values("jig --show db::s"), ["db::seed", "db::shell"]);
    for line in
        ["jig --dump ", "jig --init ", "jig --ui ", "jig --choose ", "jig --completions zsh ", "jig --show build "]
    {
        assert_eq!(values(line), [] as [&str; 0], "`{line}`");
    }
    // Run flags do not get in the way.
    assert_eq!(values("jig -n -x de"), ["deploy"]);
    assert_eq!(values("jig -- de"), ["deploy"]);
    assert_eq!(values("jig -- -"), [] as [&str; 0], "after `--` a dash is not an option");
}

// --- a recipe's arguments --------------------------------------------------

#[test]
fn positional_values_by_position() {
    assert_eq!(values("jig deploy "), ["dev", "staging", "prod"]);
    assert_eq!(values("jig deploy s"), ["staging"]);
    assert_eq!(values("jig deploy --dry-run -r 3 p"), ["prod"], "options before it do not count as positionals");
    // Free text: nothing to offer, and no file names either.
    assert_eq!(values("jig greet "), [] as [&str; 0]);
    assert_eq!(values("jig db migrate "), [] as [&str; 0]);
    // A list positional keeps completing.
    assert_eq!(comp("jig fmt ").fallback, Fallback::Files);
    assert_eq!(comp("jig fmt src lib ").fallback, Fallback::Files);
    assert_eq!(comp("jig db seed one.sql tw").fallback, Fallback::Files);
}

#[test]
fn options_when_asked_or_when_nothing_else_is_left() {
    let longs = ["--branch", "--replicas", "--ratio", "--tag", "--config", "--token", "--dry-run", "--help"];
    assert_eq!(values("jig deploy prod --"), longs);
    assert_eq!(values("jig deploy --"), longs, "also before the positional");
    let with_shorts = values("jig deploy prod -");
    assert_eq!(with_shorts[..longs.len()], longs);
    assert_eq!(with_shorts[longs.len()..], ["-b", "-r", "-t", "-c", "-h"]);
    assert_eq!(values("jig deploy prod --re"), ["--replicas"]);
    assert_eq!(values("jig deploy prod -r"), ["-r"]);
    assert_eq!(description("jig deploy prod --re", "--replicas").as_deref(), Some("Instances to run"));
    // All positionals given and nothing typed: show what else there is.
    assert_eq!(values("jig deploy prod "), longs);
    assert_eq!(values("jig build "), ["--release", "--target", "--help"]);
    assert_eq!(values("jig b "), ["--release", "--target", "--help"], "through an alias");
    assert_eq!(values("jig db shell "), ["--help"]);
}

#[test]
fn an_option_is_not_offered_twice_unless_repeatable() {
    assert_eq!(values("jig deploy prod --replicas 4 --r"), ["--ratio"]);
    assert_eq!(values("jig deploy prod -r 4 --r"), ["--ratio"]);
    assert_eq!(values("jig deploy prod -r4 --r"), ["--ratio"]);
    assert_eq!(values("jig deploy prod --replicas=4 --r"), ["--ratio"]);
    assert_eq!(values("jig deploy prod --dry-run --d"), [] as [&str; 0]);
    // `--tag` is a list.
    assert_eq!(values("jig deploy prod --tag a -t b --t"), ["--tag", "--token"]);
    assert_eq!(values("jig deploy prod --tag a -t"), ["-t"]);
}

#[test]
fn negatable_flags() {
    assert_eq!(values("jig test --"), ["--jobs", "--nocapture", "--color", "--no-color", "--help"]);
    assert_eq!(values("jig test --no"), ["--nocapture", "--no-color"]);
    // Either spelling uses the flag up.
    assert_eq!(values("jig test --no-color --"), ["--jobs", "--nocapture", "--help"]);
    assert_eq!(values("jig test --color --"), ["--jobs", "--nocapture", "--help"]);
    // A parameter that is literally called `no-cache` is just an option.
    assert_eq!(values("jig docker build --no"), ["--no-cache"]);
}

#[test]
fn option_values() {
    assert_eq!(values("jig db migrate --env "), ["dev", "staging", "prod"]);
    assert_eq!(values("jig db migrate -e "), ["dev", "staging", "prod"]);
    assert_eq!(values("jig db migrate -e s"), ["staging"]);
    assert_eq!(values("jig db migrate --dry-run -e p"), ["prod"]);
    assert_eq!(values("jig build --target "), ["linux", "macos", "windows"]);
    // Numbers and text have nothing to offer.
    assert_eq!(values("jig deploy prod --replicas "), [] as [&str; 0]);
    assert_eq!(values("jig deploy prod --token "), [] as [&str; 0]);
    // The word after a flag is not its value.
    assert_eq!(values("jig deploy --dry-run "), ["dev", "staging", "prod"]);
}

#[test]
fn values_after_equals() {
    assert_eq!(values("jig db migrate --env="), ["--env=dev", "--env=staging", "--env=prod"]);
    assert_eq!(values("jig db migrate --env=st"), ["--env=staging"]);
    assert_eq!(values("jig build --release="), ["--release=true", "--release=false"]);
    assert_eq!(values("jig build --release=f"), ["--release=false"]);
    assert_eq!(values("jig test --no-color=t"), ["--no-color=true"]);
    assert_eq!(values("jig deploy prod --replicas="), [] as [&str; 0]);
    assert_eq!(values("jig deploy prod --nope="), [] as [&str; 0]);
    assert_eq!(comp("jig deploy prod --config=dep").fallback, Fallback::Files);
}

#[test]
fn choices_come_from_the_resolver() {
    assert_eq!(values("jig deploy prod --branch "), ["main", "develop"]);
    assert_eq!(values("jig deploy prod -b d"), ["develop"]);
    assert_eq!(values("jig deploy prod --branch=m"), ["--branch=main"]);
    // A failing resolver means no candidates, not an error.
    let failing = |_: &[String], _: &str| -> Result<Vec<String>, String> { Err("command failed".into()) };
    assert_eq!(complete_in(Some(&demo()), "jig deploy prod --branch ", &failing), Completions::default());
}

#[test]
fn paths_are_left_to_the_shell() {
    assert_eq!(comp("jig deploy prod --config "), Completions { candidates: vec![], fallback: Fallback::Files });
    assert_eq!(comp("jig deploy prod -c con").fallback, Fallback::Files);
    let schema = schema(module(
        "",
        "jigfile",
        None,
        vec![recipe(
            "sync",
            1,
            vec![
                pos("from", path(PathKind::Dir)),
                pos("to", path(PathKind::File)),
                pos("force", Type::Bool).default("false", false),
                pos("modes", list(one_of(&["fast", "safe"]))).default("[]", Value::List(vec![])),
                opt("log", None, path(PathKind::Exists)).default("\"log\"", "log"),
                opt("cache", None, path(PathKind::Dir)).default("\".cache\"", ".cache"),
            ],
        )],
        vec![],
    ));
    let at = |line: &str| complete_in(Some(&schema), line, &branches);
    assert_eq!(at("jig sync ").fallback, Fallback::Dirs);
    assert_eq!(at("jig sync src ").fallback, Fallback::Files);
    assert_eq!(at("jig sync src out ").values(), ["true", "false"]);
    assert_eq!(at("jig sync src out true ").values(), ["fast", "safe"]);
    assert_eq!(at("jig sync src out true fast s").values(), ["safe"], "the list goes on");
    assert_eq!(at("jig sync --log ").fallback, Fallback::Files);
    assert_eq!(at("jig sync --cache ").fallback, Fallback::Dirs);
    assert_eq!(at("jig sync --cache=.c").fallback, Fallback::Dirs);
}

#[test]
fn nothing_but_positionals_after_double_dash() {
    assert_eq!(values("jig deploy -- "), ["dev", "staging", "prod"]);
    assert_eq!(values("jig deploy -- -"), [] as [&str; 0]);
    assert_eq!(values("jig deploy -- --d"), [] as [&str; 0]);
    assert_eq!(values("jig deploy prod -- "), [] as [&str; 0]);
    assert_eq!(values("jig build -- "), [] as [&str; 0]);
    assert_eq!(comp("jig fmt -- -x ").fallback, Fallback::Files);
}

#[test]
fn only_the_words_before_the_cursor_matter() {
    let words: Vec<String> = ["jig", "dep", "--dry-run", "prod"].iter().map(|w| w.to_string()).collect();
    assert_eq!(complete(Some(&demo()), &words, 1, &branches).values(), ["deploy"]);
    let words: Vec<String> = ["jig", "deploy", "", "--replicas", "3"].iter().map(|w| w.to_string()).collect();
    assert_eq!(complete(Some(&demo()), &words, 2, &branches).values(), ["dev", "staging", "prod"]);
    // An index past the end is an empty word.
    let words: Vec<String> = ["jig", "db"].iter().map(|w| w.to_string()).collect();
    assert_eq!(complete(Some(&demo()), &words, 2, &branches).values(), ["migrate", "rollback", "seed", "shell"]);
    assert_eq!(complete(Some(&demo()), &words, 99, &branches).values(), ["migrate", "rollback", "seed", "shell"]);
    // No words at all (not even the program) is the same as an empty line.
    assert_eq!(complete(Some(&demo()), &[], 0, &branches), comp("jig "));
}

#[test]
fn without_a_jigfile_only_jigs_own_options() {
    let none = |line: &str| complete_in(None, line, &branches);
    assert_eq!(none("jig "), Completions::default());
    assert_eq!(none("jig --"), comp("jig --"));
    assert_eq!(none("jig --color ").values(), ["auto", "always", "never"]);
    assert_eq!(none("jig build --"), Completions::default());
    assert_eq!(none("jig --show "), Completions::default());
}

#[test]
fn never_panics_on_arbitrary_lines() {
    let schema = demo();
    let lines = [
        "jig -nxf deploy prod --replicas=4 --tag a -t b -- -x",
        "jig db migrate 0042 -e staging --dry-run=false",
        "jig --color=always --show db::migrate extra",
        "jig - -- --- = : -= --= --no- -é --日本=語",
        "jig deploy -5 -r -3 --ratio=-0.5 -- -- --",
        "jig -f -f -f --file --color --port --show",
    ];
    for line in lines {
        let words: Vec<String> = line.split(' ').map(str::to_string).collect();
        for end in 0..=words.len() {
            for current in 0..=end + 1 {
                let _ = complete(Some(&schema), &words[..end], current, &branches);
                let _ = complete(None, &words[..end], current, &branches);
            }
        }
    }
}

// --- the callback protocol -------------------------------------------------

/// What `jig --complete <shell> <index> -- <words...>` prints for the demo.
fn respond(args: &str) -> String {
    match parse(&format!("jig --complete {args}")) {
        Ok(Action::Complete(request)) => request.respond(Some(&demo()), &branches),
        other => panic!("expected a completion request, got {other:?}"),
    }
}

#[test]
fn the_callback_answers_in_each_shells_format() {
    assert_eq!(respond("zsh 1 -- jig de"), "none\ndeploy:Deploy a release to an environment\n");
    assert_eq!(respond("fish 1 -- jig de"), "none\ndeploy\tDeploy a release to an environment\n");
    assert_eq!(respond("bash 1 -- jig de"), "none\ndeploy\n");
    assert_eq!(respond("zsh 2 -- jig deploy "), "none\ndev\nstaging\nprod\n");
    assert_eq!(respond("fish 3 -- jig deploy prod --re"), "none\n--replicas\tInstances to run\n");
    assert_eq!(respond("bash 3 -- jig deploy prod --config"), "none\n--config\n");
    assert_eq!(respond("bash 4 -- jig deploy prod --config "), "files\n");
    assert_eq!(
        respond("zsh 2 -- jig --show db::s"),
        "none\ndb\\:\\:seed:Load seed data\ndb\\:\\:shell:Open a database shell\n"
    );
    // Zsh and fish replace the whole word, so `--env=` stays on the candidates.
    assert_eq!(respond("zsh 3 -- jig db migrate --env=st"), "none\n--env=staging\n");
    assert_eq!(respond("fish 3 -- jig db migrate --env=st"), "none\n--env=staging\n");
}

#[test]
fn bash_gets_candidates_without_what_it_already_split_off() {
    // Bash breaks `--env=st` into three words and completes only the last.
    assert_eq!(respond("bash 5 -- jig db migrate --env = st"), "none\nstaging\n");
    assert_eq!(respond("bash 4 -- jig db migrate --env ="), "none\ndev\nstaging\nprod\n");
    assert_eq!(respond("bash 4 -- jig --show db :: s"), "none\nseed\nshell\n");
    assert_eq!(respond("bash 4 -- jig build --release = f"), "none\nfalse\n");
    assert_eq!(respond("bash 5 -- jig deploy prod --config = dep"), "files\n");
    // Words rejoined earlier on the line are understood as one.
    assert_eq!(respond("bash 6 -- jig db migrate --env = prod --d"), "none\n--dry-run\n");
}

#[test]
fn a_malformed_callback_is_silent() {
    for args in ["", "zsh", "zsh 1", "zsh one -- jig", "tcsh 1 -- jig de", "zsh 1 jig de"] {
        assert_eq!(parse(&format!("jig --complete {args}")).unwrap(), Action::Print(String::new()), "`{args}`");
    }
    // And it is only an entry point in first position.
    assert!(matches!(failed(parse("jig -n --complete zsh 1 -- jig")).kind(), CliErrorKind::UnknownOption { .. }));
}

#[test]
fn the_callback_works_without_a_jigfile() {
    let Ok(Action::Complete(request)) = parse_with(None, "jig --complete zsh 1 -- jig --col", &ctx(80)) else {
        panic!()
    };
    assert_eq!(request.respond(None, &branches), "none\n--color:Colour jig's output\n");
    assert_eq!((request.shell, request.current), (Shell::Zsh, 1));
    let Ok(Action::Complete(request)) = parse_with(None, "jig --complete bash 1 -- jig de", &ctx(80)) else { panic!() };
    assert_eq!(request.respond(None, &branches), "none\n");
}

#[test]
fn early_args_sees_the_file_of_the_line_being_completed() {
    let early = |line: &str| early_args(&argv(line));
    let e = early("jig --complete zsh 3 -- jig -f other.jig de");
    assert!(e.complete && e.standalone());
    assert_eq!(e.file, Some(PathBuf::from("other.jig")));
    assert_eq!(e.color, jig_cli::ColorChoice::Never);
    assert_eq!(early("jig --complete bash 5 -- jig --file = other.jig de").file, Some(PathBuf::from("other.jig")));
    assert_eq!(early("jig --complete fish 2 -- jig --file=other.jig ").file, Some(PathBuf::from("other.jig")));
    // A `-f` after the cursor, or belonging to a recipe, is not jig's.
    assert_eq!(early("jig --complete zsh 1 -- jig de -f later.jig").file, None);
    assert_eq!(early("jig --complete zsh 4 -- jig deploy -f x ").file, None);
    // The word under the cursor is not a finished value.
    assert_eq!(early("jig --complete zsh 2 -- jig -f oth").file, None);
    // Malformed: still a completion call, still silent.
    let e = early("jig --complete");
    assert!(e.complete && e.standalone() && e.file.is_none());
    assert!(!early("jig -n --complete").complete);
}

#[test]
fn completions_option_checks_the_shell() {
    for shell in ["bash", "zsh", "fish"] {
        assert_eq!(parse(&format!("jig --completions {shell}")).unwrap(), Action::Completions(shell.into()));
        assert!(jig_cli::render_completion_script(shell, &ctx(80)).is_ok());
    }
    let err = failed(parse("jig --completions powershell"));
    assert!(matches!(err.kind(), CliErrorKind::InvalidValue { recipe: None, param, .. } if param == "completions"));
    assert!(err.rendered().contains("expected one of bash, zsh, fish, got `powershell`"), "{err}");
    assert!(failed(parse("jig --completions zhs")).rendered().contains("tip: did you mean `zsh`?"));
    // No jigfile is needed for a valid or an invalid one.
    assert_eq!(parse_with(None, "jig --completions fish", &ctx(80)).unwrap(), Action::Completions("fish".into()));
    assert!(matches!(
        failed(parse_with(None, "jig --completions x", &ctx(80))).kind(),
        CliErrorKind::InvalidValue { .. }
    ));
}

// --- hostile values and quoting ---------------------------------------------

/// Values a `choices(...)` command could print: git allows all of this in
/// a branch name except the space and the line break.
const HOSTILE: [&str; 10] = [
    "x;touch${IFS}PWNED",
    "x two  words",
    "x$(touch PWNED)",
    "x`touch PWNED`",
    "x'q\"d",
    "x\\back\\",
    "x!bang!!",
    "x&bg|pipe>out<in",
    "x*?[glob]~#{a,b}",
    "xé日本",
];

fn hostile(_recipe: &[String], _param: &str) -> Result<Vec<String>, String> {
    let mut values: Vec<String> = HOSTILE.iter().map(|v| v.to_string()).collect();
    // These cannot be offered at all.
    values.extend(["x\ntouch PWNED".to_string(), "x\x1b[2J".to_string(), "x\ttab".to_string()]);
    Ok(values)
}

/// The answer to a callback with exactly these words.
fn answer(shell: &str, words: &[&str], current: usize, choices: &ChoiceResolver) -> String {
    let argv: Vec<std::ffi::OsString> =
        ["jig", "--complete", shell, &current.to_string(), "--"].iter().chain(words).map(Into::into).collect();
    match jig_cli::parse(&argv, Some(&demo()), &ctx(80)) {
        Ok(Action::Complete(request)) => request.respond(Some(&demo()), choices),
        other => panic!("expected a completion request, got {other:?}"),
    }
}

fn candidates(answer: &str) -> Vec<&str> {
    answer.lines().skip(1).collect()
}

#[test]
fn bash_candidates_are_escaped_for_where_they_land() {
    // Unquoted: every character with a meaning to the shell gets a backslash.
    let plain = answer("bash", &["jig", "deploy", "prod", "--branch", "x"], 4, &hostile);
    assert_eq!(
        candidates(&plain),
        [
            "x\\;touch\\$\\{IFS\\}PWNED",
            "x\\ two\\ \\ words",
            "x\\$\\(touch\\ PWNED\\)",
            "x\\`touch\\ PWNED\\`",
            "x\\'q\\\"d",
            "x\\\\back\\\\",
            "x\\!bang\\!\\!",
            "x\\&bg\\|pipe\\>out\\<in",
            "x\\*\\?\\[glob\\]\\~\\#\\{a,b\\}",
            "xé日本",
        ]
    );
    // Inside an open single quote only the quote itself needs care; what
    // is sent is what follows the opening quote.
    let single = answer("bash", &["jig", "deploy", "prod", "--branch", "'x"], 4, &hostile);
    assert_eq!(
        candidates(&single)[..5],
        ["x;touch${IFS}PWNED", "x two  words", "x$(touch PWNED)", "x`touch PWNED`", "x'\\''q\"d"]
    );
    // Inside an open double quote: `$`, backtick, quote, backslash and `!`.
    let double = answer("bash", &["jig", "deploy", "prod", "--branch", "\"x"], 4, &hostile);
    assert_eq!(
        candidates(&double)[..7],
        [
            "x;touch\\${IFS}PWNED",
            "x two  words",
            "x\\$(touch PWNED)",
            "x\\`touch PWNED\\`",
            "x'q\\\"d",
            "x\\\\back\\\\",
            "x\"'!'\"bang\"'!'\"\"'!'\"",
        ]
    );
    // After `--branch=`, with and without a quote: only what follows.
    let attached = answer("bash", &["jig", "deploy", "prod", "--branch", "=", "x"], 5, &hostile);
    assert_eq!(candidates(&attached), candidates(&plain));
    let attached = answer("bash", &["jig", "deploy", "prod", "--branch", "=", "\"x t"], 5, &hostile);
    assert_eq!(candidates(&attached), ["x two  words"]);
    // What the person typed is understood through its quoting.
    let typed = answer("bash", &["jig", "deploy", "prod", "--branch", "x\\ tw"], 4, &hostile);
    assert_eq!(candidates(&typed), ["x\\ two\\ \\ words"]);
    let typed = answer("bash", &["jig", "deploy", "prod", "--branch", "'x two  w"], 4, &hostile);
    assert_eq!(candidates(&typed), ["x two  words"]);
    // No candidate with a control character gets through, for any shell.
    for shell in ["bash", "zsh", "fish"] {
        let all = answer(shell, &["jig", "deploy", "prod", "--branch", ""], 4, &hostile);
        assert_eq!(candidates(&all).len(), HOSTILE.len(), "{shell}: {all:?}");
        assert!(!all.chars().any(|c| c.is_control() && c != '\n'), "{shell}: {all:?}");
    }
}

#[test]
fn zsh_and_fish_get_plain_values_and_quoted_words_are_understood() {
    // These shells quote what they insert, so they are given the values.
    let zsh = answer("zsh", &["jig", "deploy", "prod", "--branch", "x"], 4, &hostile);
    assert_eq!(candidates(&zsh)[..2], ["x;touch${IFS}PWNED", "x two  words"]);
    assert_eq!(candidates(&zsh)[5], "x\\\\back\\\\", "backslashes are doubled for _describe");
    let fish = answer("fish", &["jig", "deploy", "prod", "--branch", "x"], 4, &hostile);
    assert_eq!(candidates(&fish), HOSTILE);
    // Zsh hands over every word as typed.
    assert_eq!(candidates(&answer("zsh", &["jig", "'deploy'", "\"st"], 2, &branches)), ["staging"]);
    assert_eq!(candidates(&answer("zsh", &["jig", "dep\\loy", "pr"], 2, &branches)), ["prod"]);
    assert_eq!(
        candidates(&answer("zsh", &["jig", "\"dep"], 1, &branches)),
        ["deploy:Deploy a release to an environment"]
    );
    // Fish hands over the words before the cursor unquoted, and the one
    // under it as typed.
    assert_eq!(candidates(&answer("fish", &["jig", "deploy", "'st"], 2, &branches)), ["staging"]);
    assert_eq!(
        candidates(&answer("fish", &["jig", "deploy", "prod", "--branch", "x\\ tw"], 4, &hostile)),
        ["x two  words"]
    );
    // Nothing in a word is ever expanded or run: it is only compared.
    assert_eq!(candidates(&answer("zsh", &["jig", "$(touch PWNED)", ""], 2, &branches)), [] as [&str; 0]);
    assert_eq!(
        candidates(&answer("bash", &["jig", "deploy", "`touch PWNED`", "--branch", ""], 4, &branches)),
        ["main", "develop"]
    );
}

/// A word as a bash literal.
fn bash_literal(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

#[cfg(unix)]
#[test]
fn bash_inserts_hostile_candidates_without_running_anything() {
    if !have("bash") {
        eprintln!("skipped: bash is not installed");
        return;
    }
    // (the words bash would hand over, the text already on the line before
    // the completed part, what readline appends after a single match, what
    // the argument should come out as)
    let contexts: [(&[&str], &str, &str, &str); 5] = [
        (&["jig", "deploy", "prod", "--branch", "x"], "", "", ""),
        (&["jig", "deploy", "prod", "--branch", "'x"], "'", "'", ""),
        (&["jig", "deploy", "prod", "--branch", "\"x"], "\"", "\"", ""),
        (&["jig", "deploy", "prod", "--branch", "=", "x"], "--branch=", "", "--branch="),
        (&["jig", "deploy", "prod", "--branch", "=", "\"x"], "--branch=\"", "\"", "--branch="),
    ];
    for (n, (words, before, after, value_prefix)) in contexts.iter().enumerate() {
        // jig's real answer, served by the stub.
        let reply = answer("bash", words, words.len() - 1, &hostile);
        let dir = stub_dir(&format!("bash-hostile-{n}"), &reply);
        let literal: Vec<String> = words.iter().map(|w| bash_literal(w)).collect();
        // Put each candidate on a command line where readline would, and
        // let bash parse that line: it must come out as one argument,
        // equal to the original value.
        let code = format!(
            "source ./completion; COMP_WORDS=({}); COMP_CWORD={}; _jig\n\
             for entry in \"${{COMPREPLY[@]}}\"; do\n\
             eval \"set -- $BEFORE$entry$AFTER\"\n\
             printf '%s\\n' \"$#:$1\"\n\
             done",
            literal.join(" "),
            words.len() - 1
        );
        std::fs::write(dir.join("completion"), script_for("bash")).unwrap();
        let path = format!("{}:{}", dir.join("bin").display(), std::env::var("PATH").unwrap_or_default());
        let output = Command::new("bash")
            .args(["--norc", "--noprofile", "-c", &code])
            .current_dir(&dir)
            .env("PATH", path)
            .env("JIG_STUB_DIR", &dir)
            .env("BEFORE", before)
            .env("AFTER", after)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stderr), "", "context {n}");
        let expected: Vec<String> = HOSTILE.iter().map(|v| format!("1:{value_prefix}{v}")).collect();
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert_eq!(stdout.lines().collect::<Vec<_>>(), expected, "context {n}: {words:?}");
        let leftovers: Vec<String> =
            std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(!leftovers.iter().any(|f| f.contains("PWNED")), "context {n}: something ran: {leftovers:?}");
    }
}

/// Real readline, through util-linux `script`: type a prefix, press Tab,
/// press Enter, and see what the stub `jig` was run with.
#[cfg(target_os = "linux")]
#[test]
fn bash_readline_inserts_a_hostile_candidate_safely() {
    use std::io::Write;
    use std::process::Stdio;
    let script_ok = Command::new("script")
        .arg("--version")
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("util-linux"));
    if !have("bash") || !script_ok {
        eprintln!("skipped: needs bash and util-linux script");
        return;
    }
    for (n, (typed, value)) in [
        ("x\\;", "x;touch${IFS}PWNED"),
        ("x\\ ", "x two  words"),
        ("'x$", "x$(touch PWNED)"),
        ("\"x\\`", "x`touch PWNED`"),
    ]
    .into_iter()
    .enumerate()
    {
        let words = ["jig", "deploy", "prod", "--branch", typed];
        let reply = answer("bash", &words, 4, &hostile);
        assert_eq!(candidates(&reply).len(), 1, "`{typed}` should single out one value: {reply}");
        let dir = stub_dir(&format!("bash-readline-{n}"), &reply);
        // The stub answers the callback, and logs how it is finally run.
        std::fs::write(
            dir.join("bin/jig"),
            "#!/bin/sh\nif [ \"$1\" = --complete ]; then cat \"$JIG_STUB_DIR/reply.txt\"; else printf '%s\\n' \"$@\" > \"$JIG_STUB_DIR/run.log\"; fi\n",
        )
        .unwrap();
        std::fs::write(dir.join("completion"), script_for("bash")).unwrap();
        let path = format!("{}:{}", dir.join("bin").display(), std::env::var("PATH").unwrap_or_default());
        let mut child = Command::new("script")
            .args(["-qec", "bash --norc --noprofile -i", "/dev/null"])
            .current_dir(&dir)
            .env("PATH", path)
            .env("JIG_STUB_DIR", &dir)
            .env("TERM", "dumb")
            .env("HISTFILE", "/dev/null")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let input = format!("source ./completion\njig deploy prod --branch {typed}\t\nexit\n");
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        // Never hang the test suite on a shell.
        let started = std::time::Instant::now();
        let finished = loop {
            if child.try_wait().unwrap().is_some() {
                break true;
            }
            if started.elapsed() > std::time::Duration::from_secs(20) {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        if !finished {
            eprintln!("skipped: bash under script did not finish in time");
            return;
        }
        let ran = std::fs::read_to_string(dir.join("run.log")).unwrap_or_default();
        assert_eq!(ran, format!("deploy\nprod\n--branch\n{value}\n"), "typed `{typed}`");
        assert!(!dir.join("PWNED").exists(), "typed `{typed}`: the candidate was executed");
    }
}

// --- the scripts, run by real shells ---------------------------------------

fn have(shell: &str) -> bool {
    Command::new(shell).arg("--version").output().is_ok_and(|o| o.status.success())
}

fn script_for(shell: &str) -> String {
    jig_cli::render_completion_script(shell, &ctx(80)).unwrap()
}

/// A scratch directory holding a stub `jig` that records its arguments in
/// `args.log` and prints `reply.txt`.
fn stub_dir(name: &str, reply: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("jig-cli-complete-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::write(dir.join("reply.txt"), reply).unwrap();
    let stub = dir.join("bin/jig");
    std::fs::write(
        &stub,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$JIG_STUB_DIR/args.log\"\ncat \"$JIG_STUB_DIR/reply.txt\"\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    dir
}

/// Run `code` in `shell` after sourcing the completion script, with the
/// stub first on the PATH and the scratch directory as working directory.
fn run_shell(shell: &str, flags: &[&str], dir: &std::path::Path, code: &str) -> String {
    std::fs::write(dir.join("completion"), script_for(shell)).unwrap();
    let path = format!("{}:{}", dir.join("bin").display(), std::env::var("PATH").unwrap_or_default());
    let output = Command::new(shell)
        .args(flags)
        .arg("-c")
        .arg(code)
        .current_dir(dir)
        .env("PATH", path)
        .env("JIG_STUB_DIR", dir)
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    assert!(output.status.success(), "{shell} failed: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stderr), "", "{shell} wrote to stderr");
    String::from_utf8(output.stdout).unwrap()
}

fn logged_args(dir: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(dir.join("args.log")).unwrap().lines().map(str::to_string).collect()
}

#[test]
fn scripts_pass_a_syntax_check() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("jig-cli-complete-syntax");
    std::fs::create_dir_all(&dir).unwrap();
    for (shell, flag) in [("bash", "-n"), ("zsh", "-n"), ("fish", "--no-execute")] {
        if !have(shell) {
            eprintln!("skipped: {shell} is not installed, its completion script was not syntax-checked");
            continue;
        }
        let file = dir.join(format!("completion.{shell}"));
        std::fs::write(&file, script_for(shell)).unwrap();
        let output = Command::new(shell).arg(flag).arg(&file).output().unwrap();
        assert!(output.status.success(), "{shell} {flag}: {}", String::from_utf8_lossy(&output.stderr));
        assert!(output.stderr.is_empty(), "{shell} {flag}: {}", String::from_utf8_lossy(&output.stderr));
    }
}

#[cfg(unix)]
#[test]
fn bash_script_drives_the_callback() {
    if !have("bash") {
        eprintln!("skipped: bash is not installed");
        return;
    }
    // Candidates come back as COMPREPLY; the callback gets the index and the words.
    let dir = stub_dir("bash", "none\ndeploy\ndocker\n");
    let out = run_shell(
        "bash",
        &["--norc", "--noprofile"],
        &dir,
        "source ./completion; COMP_WORDS=(jig -n d); COMP_CWORD=2; _jig; printf '<%s>\\n' \"${COMPREPLY[@]}\"; complete -p jig",
    );
    assert_eq!(out, "<deploy>\n<docker>\ncomplete -o nosort -F _jig jig\n");
    assert_eq!(logged_args(&dir), ["--complete", "bash", "2", "--", "jig", "-n", "d"]);

    // Words with spaces survive, and an empty current word is passed as such.
    let dir = stub_dir("bash-empty", "none\ntwo words\n");
    let out = run_shell(
        "bash",
        &["--norc", "--noprofile"],
        &dir,
        "source ./completion; COMP_WORDS=(jig greet 'big world' ''); COMP_CWORD=3; _jig; printf '<%s>\\n' \"${COMPREPLY[@]}\"",
    );
    assert_eq!(out, "<two words>\n");
    assert_eq!(logged_args(&dir), ["--complete", "bash", "3", "--", "jig", "greet", "big world", ""]);

    // No candidates: an empty reply, and no stray empty entry.
    let dir = stub_dir("bash-none", "none\n");
    let out = run_shell(
        "bash",
        &["--norc", "--noprofile"],
        &dir,
        "set -u; source ./completion; COMP_WORDS=(jig zz); COMP_CWORD=1; _jig; echo \"count=${#COMPREPLY[@]}\"",
    );
    assert_eq!(out, "count=0\n");

    // A jig that fails or prints nothing is not a problem either.
    let dir = stub_dir("bash-broken", "");
    std::fs::write(dir.join("bin/jig"), "#!/bin/sh\necho oops >&2\nexit 3\n").unwrap();
    let out = run_shell(
        "bash",
        &["--norc", "--noprofile"],
        &dir,
        "source ./completion; COMP_WORDS=(jig de); COMP_CWORD=1; _jig; echo \"count=${#COMPREPLY[@]} status=$?\"",
    );
    assert_eq!(out, "count=0 status=0\n");
}

#[cfg(unix)]
#[test]
fn bash_script_completes_files_itself() {
    if !have("bash") {
        eprintln!("skipped: bash is not installed");
        return;
    }
    let dir = stub_dir("bash-files", "files\n");
    std::fs::write(dir.join("deploy.toml"), "").unwrap();
    std::fs::write(dir.join("deploy notes.txt"), "").unwrap();
    std::fs::create_dir_all(dir.join("deploy.d")).unwrap();
    let code = |words: &str, index: usize| {
        format!(
            "source ./completion; COMP_WORDS=({words}); COMP_CWORD={index}; _jig; printf '<%s>\\n' \"${{COMPREPLY[@]}}\" | sort"
        )
    };
    let out = run_shell("bash", &["--norc", "--noprofile"], &dir, &code("jig deploy prod --config dep", 4));
    assert_eq!(out, "<deploy notes.txt>\n<deploy.d>\n<deploy.toml>\n");
    // After `--config=` bash's current word is the `=` itself.
    let out = run_shell("bash", &["--norc", "--noprofile"], &dir, &code("jig deploy prod --config = dep", 5));
    assert_eq!(out, "<deploy notes.txt>\n<deploy.d>\n<deploy.toml>\n");
    let out = run_shell("bash", &["--norc", "--noprofile"], &dir, &code("jig deploy prod --config =", 4));
    assert!(out.contains("<deploy.toml>\n") && out.contains("<bin>\n"), "{out}");

    let dir = stub_dir("bash-dirs", "dirs\n");
    std::fs::write(dir.join("deploy.toml"), "").unwrap();
    std::fs::create_dir_all(dir.join("deploy.d")).unwrap();
    let out = run_shell("bash", &["--norc", "--noprofile"], &dir, &code("jig sync dep", 2));
    assert_eq!(out, "<deploy.d>\n");
}

#[cfg(unix)]
#[test]
fn zsh_script_drives_the_callback() {
    if !have("zsh") {
        eprintln!("skipped: zsh is not installed");
        return;
    }
    // The completion system's functions are replaced by ones that report
    // how they were called.
    let stubs = "compdef() { print -r -- \"compdef $*\" }\n\
                 _describe() { local name=${@[-1]}; print -r -- \"describe $*\"; print -rl -- \"${(@P)name}\" }\n\
                 _files() { print -r -- \"files $*\" }\n\
                 compset() { print -r -- \"compset $*\" }\n";
    let dir = stub_dir("zsh", "none\ndeploy:Deploy a release to an environment\ndb\\:\\:x:With: colons\n");
    let out = run_shell(
        "zsh",
        &["-f"],
        &dir,
        &format!("{stubs}source ./completion; words=(jig -n d); CURRENT=3; _jig; print \"status=$?\""),
    );
    assert_eq!(
        out,
        "compdef _jig jig\ndescribe -V jig candidates\ndeploy:Deploy a release to an environment\ndb\\:\\:x:With: colons\nstatus=0\n"
    );
    // CURRENT is one-based; the callback's index is zero-based.
    assert_eq!(logged_args(&dir), ["--complete", "zsh", "2", "--", "jig", "-n", "d"]);

    // An empty current word is still passed.
    let dir = stub_dir("zsh-empty", "none\ndev\nprod\n");
    let out =
        run_shell("zsh", &["-f"], &dir, &format!("{stubs}source ./completion; words=(jig deploy ''); CURRENT=3; _jig"));
    assert_eq!(out, "compdef _jig jig\ndescribe -V jig candidates\ndev\nprod\n");
    assert_eq!(logged_args(&dir), ["--complete", "zsh", "2", "--", "jig", "deploy", ""]);

    // Nothing to offer: no call to _describe, and a non-zero status so that
    // zsh can say so.
    let dir = stub_dir("zsh-none", "none\n");
    let out = run_shell(
        "zsh",
        &["-f"],
        &dir,
        &format!("{stubs}source ./completion; words=(jig zz); CURRENT=2; _jig; print \"status=$?\""),
    );
    assert_eq!(out, "compdef _jig jig\nstatus=1\n");

    // File and directory completion are zsh's own.
    let dir = stub_dir("zsh-files", "files\n");
    let out = run_shell(
        "zsh",
        &["-f"],
        &dir,
        &format!("{stubs}source ./completion; words=(jig fmt ''); CURRENT=3; PREFIX=''; _jig"),
    );
    assert_eq!(out, "compdef _jig jig\nfiles \n");
    let out = run_shell(
        "zsh",
        &["-f"],
        &dir,
        &format!("{stubs}source ./completion; words=(jig deploy --config=dep); CURRENT=3; PREFIX='--config=dep'; _jig"),
    );
    assert_eq!(out, "compdef _jig jig\ncompset -P *=\nfiles \n");
    let dir = stub_dir("zsh-dirs", "dirs\n");
    let out = run_shell(
        "zsh",
        &["-f"],
        &dir,
        &format!("{stubs}source ./completion; words=(jig sync ''); CURRENT=3; PREFIX=''; _jig"),
    );
    assert_eq!(out, "compdef _jig jig\nfiles -/\n");

    // A broken jig stays quiet.
    let dir = stub_dir("zsh-broken", "");
    std::fs::write(dir.join("bin/jig"), "#!/bin/sh\necho oops >&2\nexit 3\n").unwrap();
    let out = run_shell(
        "zsh",
        &["-f"],
        &dir,
        &format!("{stubs}source ./completion; words=(jig de); CURRENT=2; _jig; print \"status=$?\""),
    );
    assert_eq!(out, "compdef _jig jig\nstatus=1\n");
}
