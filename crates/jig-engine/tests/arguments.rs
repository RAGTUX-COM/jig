//! `Project::check_arguments`: validating supplied values up front.

mod common;

use common::{Fixture, invocation, project, run_with};
use jig_engine::{ArgumentError, Project};
use jig_model::{Invocation, Value};

fn list(items: &[&str]) -> Value {
    Value::List(items.iter().map(|s| Value::from(*s)).collect())
}

fn error(param: &str, message: &str, help: Option<&str>) -> ArgumentError {
    ArgumentError { param: param.to_string(), message: message.to_string(), help: help.map(str::to_string) }
}

const DEPLOY: &str = concat!(
    "envs := [\"dev\", \"staging\", \"prod\"]\n",
    "deploy(\n",
    "    env: choices(envs),\n",
    "    --replicas -r: int(1..16) = 2,\n",
    "    --ratio: float(0.0..1.0) = 0.5,\n",
    "    --level: \"low\" | \"high\" = \"low\",\n",
    "    --branch: choices(`echo x >> choices.log; printf 'main\\ndevelop\\n'`) = \"main\",\n",
    "    --config: path(file) = \"\",\n",
    "    --out: path(dir) = \"\",\n",
    "    --any: path = \"\",\n",
    "    --tags: [int] = [],\n",
    "    --files: [path(exists)],\n",
    "    --dry-run,\n",
    "    --token: secret = `echo x >> defaults.log; echo generated`,\n",
    "    --stamp: string = error(\"defaults are not evaluated\"),\n",
    "):\n",
    "    echo deploying\n",
);

fn deploy() -> Fixture {
    Fixture::new(&[("jigfile", DEPLOY), ("conf.toml", ""), ("out/keep", "")])
}

fn check(fixture: &Fixture, project: &Project, call: Invocation) -> Vec<ArgumentError> {
    project.check_arguments(&call, &fixture.options())
}

#[test]
fn good_arguments_have_no_errors() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = deploy();
    let project = fixture.load();
    let call = invocation("deploy")
        .arg("env", "prod")
        .arg("replicas", "4")
        .arg("ratio", 1_i64)
        .arg("level", "high")
        .arg("branch", "develop")
        .arg("config", "conf.toml")
        .arg("out", "out")
        .arg("any", "no/such/thing")
        .arg("tags", list(&["1", "2"]))
        .arg("files", list(&["conf.toml", "out"]))
        .arg("dry-run", true)
        .arg("token", "s3cr3t");
    assert_eq!(check(&fixture, &project, call), []);
    // Nothing supplied, nothing to complain about: required parameters
    // that are missing are not this function's business.
    assert_eq!(check(&fixture, &project, invocation("deploy")), []);
}

#[test]
fn each_kind_of_bad_value() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = deploy();
    let project = fixture.load();
    let one = |name: &str, value: Value| {
        let mut errors = check(&fixture, &project, invocation("deploy").arg(name, value));
        assert_eq!(errors.len(), 1, "{errors:?}");
        errors.remove(0)
    };
    // The type.
    assert_eq!(one("replicas", "many".into()), error("replicas", "expected an integer, got `many`", None));
    assert_eq!(one("replicas", 32_i64.into()), error("replicas", "32 is not between 1 and 16", None));
    assert_eq!(one("ratio", 1.5.into()), error("ratio", "1.5 is not between 0.0 and 1.0", None));
    assert_eq!(one("level", "mid".into()), error("level", "expected one of low, high, got `mid`", None));
    assert_eq!(one("dry-run", "yes".into()), error("dry-run", "expected `true` or `false`, got `yes`", None));
    assert_eq!(one("tags", list(&["1", "x"])), error("tags", "expected an integer, got `x`", None));
    assert_eq!(one("replicas", list(&["1"])), error("replicas", "expected an integer, got a list", None));
    assert_eq!(one("files", list(&[])), error("files", "at least one value is needed", None));
    // `choices(...)`, with a suggestion or the list.
    assert_eq!(
        one("env", "prd".into()),
        error("env", "`prd` is not one of the allowed values", Some("did you mean `prod`?"))
    );
    assert_eq!(
        one("env", "qa".into()),
        error("env", "`qa` is not one of the allowed values", Some("expected one of dev, staging, prod"))
    );
    assert_eq!(
        one("branch", "feature".into()),
        error("branch", "`feature` is not one of the allowed values", Some("expected one of main, develop"))
    );
    // Paths, relative to the invocation directory.
    assert_eq!(one("config", "afile".into()), error("config", "`afile` does not exist", None));
    assert_eq!(one("config", "out".into()), error("config", "`out` is not a file", None));
    assert_eq!(one("out", "conf.toml".into()), error("out", "`conf.toml` is not a directory", None));
    assert_eq!(one("files", list(&["conf.toml", "gone"])), error("files", "`gone` does not exist", None));
    assert_eq!(
        one("config", "".into()),
        error("config", "the path is empty", Some("give the path of an existing file"))
    );
    assert_eq!(
        one("files", list(&[""])),
        error("files", "the path is empty", Some("give the path of an existing file or directory"))
    );
    // A name that is not a parameter.
    assert_eq!(
        one("replica", 1_i64.into()),
        error("replica", "recipe `deploy` has no parameter `replica`", Some("did you mean `replicas`?"))
    );
    assert_eq!(one("zzz", 1_i64.into()), error("zzz", "recipe `deploy` has no parameter `zzz`", None));
}

#[test]
fn every_bad_argument_is_reported_once() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = deploy();
    let project = fixture.load();
    let call = invocation("deploy")
        .arg("zzz", 1_i64)
        .arg("files", list(&["gone", "also-gone"]))
        .arg("tags", list(&["x", "y"]))
        .arg("env", "qa")
        .arg("replicas", 0_i64)
        .arg("level", "high");
    let errors = check(&fixture, &project, call);
    // Unknown names first, then the parameters in the order they are declared.
    let params: Vec<&str> = errors.iter().map(|e| e.param.as_str()).collect();
    assert_eq!(params, ["zzz", "env", "replicas", "tags", "files"]);
    assert_eq!(errors[3].message, "expected an integer, got `x`");
    assert_eq!(errors[4].message, "`gone` does not exist");
    for error in &errors {
        assert!(!error.message.contains("invalid value"), "{error:?}");
        assert!(!error.message.contains("help:") && !error.message.contains('\n'), "{error:?}");
    }
}

#[test]
fn nothing_runs_except_the_choices_of_a_supplied_parameter() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = deploy();
    let project = fixture.load();
    // Defaults are not evaluated: `--token`'s would write a file and
    // `--stamp`'s would fail; `--branch` is not supplied, so its choices
    // are not asked for either.
    assert_eq!(check(&fixture, &project, invocation("deploy").arg("env", "dev")), []);
    assert!(!fixture.path("defaults.log").exists());
    assert!(!fixture.path("choices.log").exists());
    // Supplying `--branch` runs its `choices(...)` command, and only that.
    assert_eq!(check(&fixture, &project, invocation("deploy").arg("branch", "main")), []);
    assert_eq!(std::fs::read_to_string(fixture.path("choices.log")).unwrap(), "x\n");
    assert!(!fixture.path("defaults.log").exists());
}

#[test]
fn paths_are_relative_to_the_invocation_directory() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = Fixture::new(&[("jigfile", "show(file: path(file)):\n    cat {{file}}\n"), ("work/data.txt", "x")]);
    let project = fixture.load();
    let call = invocation("show").arg("file", "data.txt");
    assert_eq!(project.check_arguments(&call, &fixture.options_in(&fixture.path("work"))), []);
    assert_eq!(project.check_arguments(&call, &fixture.options()), [error("file", "`data.txt` does not exist", None)]);
}

#[test]
fn secrets_are_not_quoted() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project("login(--token: secret, --pins: [secret] = []):\n    echo ok\n");
    let project = fixture.load();
    let secret = "s3cr3t-hunter2-value";
    let call = invocation("login").arg("token", list(&[secret])).arg("pins", Value::List(vec![list(&[secret])]));
    let errors = project.check_arguments(&call, &fixture.options());
    assert_eq!(
        errors,
        [error("token", "not a valid secret value", None), error("pins", "not a valid secret value", None)]
    );
    assert!(!format!("{errors:?}").contains(secret));
}

#[test]
fn the_recipe_is_resolved_like_a_run_resolves_it() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = Fixture::new(&[
        ("jigfile", "mod db\nalias b := build\n[default]\nbuild(--jobs: int = 1):\n    echo build\n"),
        ("db.jig", "migrate(--steps: int(1..) = 1):\n    echo migrate\n"),
    ]);
    let project = fixture.load();
    let options = fixture.options();
    let bad = |call: Invocation| project.check_arguments(&call, &options).len();
    assert_eq!(bad(invocation("build").arg("jobs", "x")), 1);
    assert_eq!(bad(invocation("b").arg("jobs", "x")), 1, "through an alias");
    assert_eq!(bad(invocation("").arg("jobs", "x")), 1, "the default recipe");
    assert_eq!(bad(invocation("db migrate").arg("steps", 0_i64)), 1, "in a module");
    // An unknown recipe is not an argument error; running reports it.
    assert_eq!(bad(invocation("nope").arg("jobs", "x")), 0);
    assert_eq!(bad(invocation("db").arg("steps", 1_i64)), 0);
}

#[test]
fn choices_that_cannot_be_evaluated_are_left_to_the_run() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project("r(--branch: choices(`echo nope >&2; exit 2`) = \"x\"):\n    echo {{branch}}\n");
    let project = fixture.load();
    let call = invocation("r").arg("branch", "main");
    // Not the caller's mistake, so not an argument error...
    assert_eq!(project.check_arguments(&call, &fixture.options()), []);
    // ...the run says what is wrong, and where.
    let outcome = run_with(&project, call, &fixture.options(), true);
    assert_eq!(outcome.error(), "jigfile:1:21: backtick command failed with exit code 2: nope");
}

/// The run is the authority, and says the same thing in the same words.
#[test]
fn a_run_reports_the_same_failures_in_the_same_words() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = deploy();
    let project = fixture.load();
    let display = |param: &str| if param == "env" { param.to_string() } else { format!("--{param}") };
    let cases: Vec<(&str, Value)> = vec![
        ("replicas", "many".into()),
        ("replicas", 32_i64.into()),
        ("ratio", 1.5.into()),
        ("level", "mid".into()),
        ("tags", list(&["1", "x"])),
        ("files", list(&[])),
        ("env", "prd".into()),
        ("env", "qa".into()),
        ("branch", "feature".into()),
        ("config", "afile".into()),
        ("config", "".into()),
        ("out", "conf.toml".into()),
        ("files", list(&["gone"])),
        ("token", list(&["x"])),
    ];
    for (param, value) in cases {
        // Everything else is supplied and valid, so the run gets that far.
        let mut call = invocation("deploy")
            .arg("env", "dev")
            .arg("files", list(&["conf.toml"]))
            .arg("token", "t")
            .arg("stamp", "s");
        call = call.arg(param, value.clone());
        let errors = project.check_arguments(&call, &fixture.options());
        assert_eq!(errors.len(), 1, "{param} = {value:?}: {errors:?}");
        let mut expected = format!("invalid value for `{}`: {}", display(param), errors[0].message);
        if let Some(help) = &errors[0].help {
            expected.push_str(&format!("\nhelp: {help}"));
        }
        let outcome = run_with(&project, call, &fixture.options(), true);
        assert_eq!(outcome.error(), expected, "{param} = {value:?}");
        assert!(outcome.steps().is_empty());
    }
    // An unknown name, likewise.
    let call = invocation("deploy").arg("replica", 1_i64);
    let errors = project.check_arguments(&call, &fixture.options());
    let outcome = run_with(&project, call, &fixture.options(), true);
    assert_eq!(outcome.error(), format!("{}\nhelp: {}", errors[0].message, errors[0].help.as_deref().unwrap()));
}

#[test]
fn accepted_arguments_are_accepted_by_the_run() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = deploy();
    let project = fixture.load();
    let call = invocation("deploy")
        .arg("env", "prod")
        .arg("config", "conf.toml")
        .arg("files", list(&["out"]))
        .arg("token", "t")
        .arg("stamp", "s");
    assert_eq!(project.check_arguments(&call, &fixture.options()), []);
    run_with(&project, call, &fixture.options(), true).assert_success();
}
