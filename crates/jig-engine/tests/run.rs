//! End-to-end runs with a collecting sink in capture mode.

mod common;

use common::{Fixture, Outcome, invocation, project, run_with};
use jig_engine::{Project, StdioMode};
use jig_model::{Invocation, RunEvent, StepId, StepStatus, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn list(items: &[&str]) -> Value {
    Value::List(items.iter().map(|s| Value::from(*s)).collect())
}

fn have(program: &str) -> bool {
    std::process::Command::new(program)
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok()
}

// ---- binding --------------------------------------------------------------

const GREET: &str = concat!(
    "greet(name = \"world\", --greeting -g: string = \"hello\", --times: int(1..3) = 1, --shout, --tags: [string] = []):\n",
    "    echo \"{{greeting}} {{name}} x{{times}} shout=$shout tags=[{{tags}}]\"\n",
);

#[test]
fn defaults_apply_when_nothing_is_supplied() {
    if common::skip_without_sh() {
        return;
    }
    let outcome = project(GREET).run("greet");
    outcome.assert_success();
    // The script refers to each value; the values are passed with it.
    assert_eq!(
        outcome.steps(),
        [(
            "greet".to_string(),
            "echo \"${__jig_greeting} ${__jig_name} x${__jig_times} shout=$shout tags=[${__jig_tags}]\"".to_string()
        )]
    );
    assert_eq!(outcome.given(0), ["__jig_greeting=hello", "__jig_name=world", "__jig_times=1", "__jig_tags="]);
    assert_eq!(outcome.stdout(), "hello world x1 shout=false tags=[]\n");
    assert_eq!(outcome.stderr(), "");
}

#[test]
fn supplied_arguments_replace_defaults() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(GREET);
    let call = invocation("greet")
        .arg("name", "jig")
        .arg("greeting", "hi")
        .arg("times", 3_i64)
        .arg("shout", true)
        .arg("tags", list(&["a", "b c"]));
    let outcome = fixture.run_invocation(call);
    outcome.assert_success();
    // Inside the double quotes the list is plain text, its items joined by spaces.
    assert_eq!(outcome.stdout(), "hi jig x3 shout=true tags=[a b c]\n");
}

#[test]
fn values_are_coerced_to_the_parameter_type() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(
        "r(n: int, --ratio: float = 0.5, --label: string = \"\", --items: [int] = []):\n    echo {{n + 1}} {{ratio}} {{label}} {{items}}\n",
    );
    // Text for a number, a whole float for an int, a number for a string,
    // and a single value for a list.
    let call = invocation("r").arg("n", "41").arg("ratio", 2_i64).arg("label", 7_i64).arg("items", "5");
    let outcome = fixture.run_invocation(call);
    outcome.assert_success();
    assert_eq!(outcome.stdout(), "42 2 7 5\n");
    let outcome = fixture.run_invocation(invocation("r").arg("n", 41.0));
    // An empty string is still a word; an empty list is nothing.
    assert_eq!(outcome.scripts()[0], "echo \"${__jig_1}\" \"${__jig_ratio}\" \"${__jig_label}\" ");
    assert_eq!(outcome.given(0), ["__jig_1=42", "__jig_ratio=0.5", "__jig_label="]);
    assert_eq!(outcome.stdout(), "42 0.5 \n");
}

#[test]
fn every_value_is_validated_again() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(concat!(
        "r(env: \"dev\" | \"prod\" = \"dev\", --times: int(1..3) = 1, --flag, --ratio: float(0.0..1.0) = 0.5, --tags: [int] = []):\n",
        "    echo ran\n",
    ));
    let fails = |call: Invocation| {
        let outcome = fixture.run_invocation(call);
        assert!(outcome.steps().is_empty(), "nothing runs with a bad argument");
        outcome.error().to_string()
    };
    assert_eq!(fails(invocation("r").arg("times", 4_i64)), "invalid value for `--times`: 4 is not between 1 and 3");
    assert_eq!(
        fails(invocation("r").arg("times", "many")),
        "invalid value for `--times`: expected an integer, got `many`"
    );
    assert_eq!(
        fails(invocation("r").arg("times", 1.5)),
        "invalid value for `--times`: expected an integer, got a number"
    );
    assert_eq!(fails(invocation("r").arg("env", "qa")), "invalid value for `env`: expected one of dev, prod, got `qa`");
    assert_eq!(
        fails(invocation("r").arg("flag", "yes")),
        "invalid value for `--flag`: expected `true` or `false`, got `yes`"
    );
    assert_eq!(fails(invocation("r").arg("ratio", 1.5)), "invalid value for `--ratio`: 1.5 is not between 0.0 and 1.0");
    assert_eq!(
        fails(invocation("r").arg("tags", list(&["1", "x"]))),
        "invalid value for `--tags`: expected an integer, got `x`"
    );
    assert_eq!(
        fails(invocation("r").arg("env", list(&["dev"]))),
        "invalid value for `env`: expected one of the allowed values, got a list"
    );
    assert_eq!(
        fails(invocation("r").arg("time", 2_i64)),
        "recipe `r` has no parameter `time`\nhelp: did you mean `times`?"
    );
    assert_eq!(fails(invocation("r").arg("zzz", 2_i64)), "recipe `r` has no parameter `zzz`");
}

#[test]
fn missing_required_parameters() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project("deploy(env, --token: string, --files: [string]):\n    echo ran\n");
    let error = |call: Invocation| fixture.run_invocation(call).error().to_string();
    assert_eq!(error(invocation("deploy")), "missing required argument `env` for recipe `deploy`");
    assert_eq!(error(invocation("deploy").arg("env", "prod")), "missing required option `--token` for recipe `deploy`");
    let call = invocation("deploy").arg("env", "prod").arg("token", "t");
    assert_eq!(error(call.clone()), "missing required option `--files` for recipe `deploy`");
    // A list without a default needs at least one value.
    assert_eq!(
        error(call.clone().arg("files", list(&[]))),
        "invalid value for `--files`: at least one value is needed"
    );
    fixture.run_invocation(call.arg("files", list(&["a"]))).assert_success();
}

#[test]
fn defaults_can_use_earlier_parameters_and_variables() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(concat!(
        "registry := \"example.com\"\n",
        "push(name, --tag: string = \"latest\", --image: string = registry / name + \":\" + tag):\n",
        "    echo {{image}}\n",
    ));
    assert_eq!(fixture.run_invocation(invocation("push").arg("name", "app")).stdout(), "example.com/app:latest\n");
    assert_eq!(
        fixture.run_invocation(invocation("push").arg("name", "app").arg("tag", "v2")).stdout(),
        "example.com/app:v2\n"
    );
    assert_eq!(fixture.run_invocation(invocation("push").arg("name", "app").arg("image", "other")).stdout(), "other\n");
}

#[test]
fn a_default_is_evaluated_only_when_needed() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(concat!(
        "r(--stamp: string = `echo evaluated >> defaults.log; echo generated`, --must: string = error(\"--must is required\")):\n",
        "    echo {{stamp}} {{must}}\n",
    ));
    let outcome = fixture.run_invocation(invocation("r").arg("stamp", "given").arg("must", "ok"));
    assert_eq!(outcome.stdout(), "given ok\n");
    assert!(!fixture.path("defaults.log").exists(), "the default was not evaluated");

    let outcome = fixture.run_invocation(invocation("r").arg("must", "ok"));
    assert_eq!(outcome.stdout(), "generated ok\n");
    assert_eq!(std::fs::read_to_string(fixture.path("defaults.log")).unwrap(), "evaluated\n");

    let outcome = fixture.run("r");
    assert_eq!(outcome.error(), "jigfile:1:88: --must is required");
    assert!(outcome.steps().is_empty());
}

#[test]
fn a_run_time_default_is_checked_against_the_type() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(
        "r(--n: int(1..4) = env(\"JIG_TEST_SURELY_UNSET\", 99), --b: \"x\" | \"y\" = `echo z`):\n    echo {{n}}\n",
    );
    let outcome = fixture.run("r");
    assert_eq!(outcome.error(), "jigfile:1:20: invalid default for `--n`: 99 is not between 1 and 4");
    let outcome = fixture.run_invocation(invocation("r").arg("n", 2_i64));
    assert_eq!(outcome.error(), "jigfile:1:71: invalid default for `--b`: expected one of x, y, got `z`");
}

// ---- environment ----------------------------------------------------------

#[test]
fn parameters_are_exported_to_the_script() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(concat!(
        "r(name, --dry-run, --keep-going: bool = true, --count: int = 3, --ratio: float = 0.5, --tag: [string] = [], --empty: string = \"\"):\n",
        "    printf '%s|' \"$name\" \"$dry_run\" \"$keep_going\" \"$count\" \"$ratio\" \"$tag\" \"${empty-unset}\"\n",
    ));
    let call = invocation("r").arg("name", "it's $HOME").arg("dry-run", true).arg("tag", list(&["a b", "c"]));
    let outcome = fixture.run_invocation(call);
    outcome.assert_success();
    // Bools are true/false; list items are separated by newlines.
    assert_eq!(outcome.stdout(), "it's $HOME|true|true|3|0.5|a b\nc||");
}

#[test]
fn exported_variables_reach_the_script() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(concat!(
        "export APP_NAME := \"demo\"\n",
        "export build-id := `echo 42`\n",
        "export LIST := [\"a\", \"b\"]\n",
        "private_value := \"hidden\"\n",
        "show:\n",
        "    echo \"$APP_NAME $build_id ${private_value-unset} [{{private_value}}]\"\n",
        "    echo \"$LIST\"\n",
    ));
    let outcome = fixture.run("show");
    outcome.assert_success();
    assert_eq!(outcome.stdout(), "demo 42 unset [hidden]\na\nb\n");
}

#[test]
fn set_export_exports_every_variable() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project("set export\none := \"1\"\ntwo := one + \"2\"\nshow:\n    echo \"$one $two\"\n");
    assert_eq!(fixture.run("show").stdout(), "1 12\n");
    let fixture = project("set export := false\none := \"1\"\nshow:\n    echo \"${one-unset} {{one}}\"\n");
    assert_eq!(fixture.run("show").stdout(), "unset 1\n");
}

#[test]
fn a_parameter_wins_over_an_exported_variable() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(
        "export target := \"from-variable\"\nshow(target = \"from-parameter\"):\n    echo \"$target {{target}}\"\nother:\n    echo \"$target\"\n",
    );
    assert_eq!(fixture.run("show").stdout(), "from-parameter from-parameter\n");
    assert_eq!(fixture.run("other").stdout(), "from-variable\n");
}

#[test]
fn variables_are_lazy_and_evaluated_once_per_run() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(concat!(
        "stamp := `echo x >> evaluations.log; echo stamped`\n",
        "never := `echo x >> never.log`\n",
        "broken := error(\"only when used\")\n",
        "a:\n    echo {{stamp}}\n",
        "b: a\n    echo {{stamp}} {{stamp}}\n",
        "c:\n    echo {{broken}}\n",
        "d:\n    echo plain\n",
    ));
    let outcome = fixture.run("b");
    outcome.assert_success();
    assert_eq!(outcome.stdout(), "stamped\nstamped stamped\n");
    assert_eq!(std::fs::read_to_string(fixture.path("evaluations.log")).unwrap(), "x\n", "once for the whole run");
    assert!(!fixture.path("never.log").exists(), "an unused variable is not evaluated");
    // A second run evaluates again.
    fixture.run("a").assert_success();
    assert_eq!(std::fs::read_to_string(fixture.path("evaluations.log")).unwrap(), "x\nx\n");
    // A recipe that uses no variables evaluates none.
    fixture.run("d").assert_success();
    assert_eq!(std::fs::read_to_string(fixture.path("evaluations.log")).unwrap(), "x\nx\n");
    assert_eq!(fixture.run("c").error(), "jigfile:3:11: only when used");
}

#[test]
fn dotenv_values_are_in_the_environment() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = Fixture::new(&[
        (
            "jigfile",
            "set dotenv\nurl := env(\"JIG_TEST_DB_URL\")\nshow:\n    echo \"$JIG_TEST_DB_URL $JIG_TEST_QUOTED {{url}} {{`echo $JIG_TEST_DB_URL`}}\"\n",
        ),
        (
            ".env",
            "# settings\nJIG_TEST_DB_URL=postgres://localhost/demo\nexport JIG_TEST_QUOTED=\"two words\"\nPATH=/nonexistent\n",
        ),
    ]);
    let outcome = fixture.run("show");
    outcome.assert_success();
    // In the script, in `env()`, and in backticks.
    assert_eq!(
        outcome.stdout(),
        "postgres://localhost/demo two words postgres://localhost/demo postgres://localhost/demo\n"
    );
    // The real environment is not replaced: `echo` was still found on PATH.
}

#[test]
fn dotenv_paths_and_missing_files() {
    if common::skip_without_sh() {
        return;
    }
    // `set dotenv` tolerates a missing file.
    project("set dotenv\nshow:\n    echo ok\n").run("show").assert_success();
    // A named file is relative to the module and must exist.
    let fixture = Fixture::new(&[
        ("jigfile", "set dotenv := \"config/local.env\"\nmod sub\nshow:\n    echo \"$JIG_TEST_WHERE\"\n"),
        ("config/local.env", "JIG_TEST_WHERE=root\n"),
        ("sub/mod.jig", "set dotenv := \"missing.env\"\nshow:\n    echo \"${JIG_TEST_WHERE-unset}\"\nplain:\n"),
    ]);
    assert_eq!(fixture.run("show").stdout(), "root\n");
    let outcome = fixture.run("sub show");
    assert_eq!(outcome.error(), format!("dotenv file `{}` does not exist", fixture.path("sub/missing.env").display()));
    // Settings belong to the module that declares them.
    let fixture = Fixture::new(&[
        ("jigfile", "set dotenv\nmod sub\nshow:\n    echo \"$JIG_TEST_WHERE\"\n"),
        (".env", "JIG_TEST_WHERE=root\n"),
        ("sub.jig", "show:\n    echo \"${JIG_TEST_WHERE-unset}\"\n"),
    ]);
    assert_eq!(fixture.run("show").stdout(), "root\n");
    assert_eq!(fixture.run("sub show").stdout(), "unset\n");
}

#[test]
fn a_malformed_dotenv_file_is_an_error() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = Fixture::new(&[("jigfile", "set dotenv\nshow:\n    echo ok\n"), (".env", "GOOD=1\nnot a pair\n")]);
    let outcome = fixture.run("show");
    assert_eq!(outcome.error(), format!("{}: line 2: expected `NAME=value`", fixture.path(".env").display()));
}

// ---- shell and working directory ------------------------------------------

#[test]
fn the_shell_setting_runs_the_whole_body_as_one_script() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(
        "set shell := [\"sh\", \"-c\"]\nr:\n    x=1\n    false\n    if [ \"$x\" = 1 ]; then\n      echo \"still here\"\n    fi\n",
    );
    // No `-e`: the failing command does not stop the script.
    let outcome = fixture.run("r");
    outcome.assert_success();
    assert_eq!(outcome.stdout(), "still here\n");
    assert_eq!(outcome.scripts(), ["x=1\nfalse\nif [ \"$x\" = 1 ]; then\n  echo \"still here\"\nfi"]);
    // The default shell is `sh -eu -c`.
    let outcome = project("r:\n    false\n    echo unreachable\n").run("r");
    assert_eq!(outcome.status, StepStatus::Failed { code: 1 });
    assert_eq!(outcome.stdout(), "");
    let outcome = project("r:\n    echo \"$JIG_TEST_SURELY_UNSET\"\n").run("r");
    assert!(matches!(outcome.status, StepStatus::Failed { .. }), "-u rejects unset variables");
}

#[test]
fn bash_shell_from_the_demo() {
    if common::skip_without_sh() {
        return;
    }
    if !have("bash") {
        eprintln!("bash not available; skipping");
        return;
    }
    let fixture = project(
        "set shell := [\"bash\", \"-euo\", \"pipefail\", \"-c\"]\nr:\n    false | true\n    echo unreachable\n",
    );
    let outcome = fixture.run("r");
    assert_eq!(outcome.status, StepStatus::Failed { code: 1 });
    assert_eq!(outcome.stdout(), "");
}

#[test]
fn shebang_recipes_run_with_their_interpreter() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(
        "greet(name = \"world\", --shout):\n    #!/bin/sh\n    if [ \"$shout\" = true ]; then echo \"HELLO $name\"; else echo \"hello $name\"; fi\n    echo {{name}} \"$(basename \"$(pwd)\")\" > where.txt\n",
    );
    let outcome = fixture.run_invocation(invocation("greet").arg("shout", true));
    outcome.assert_success();
    assert_eq!(outcome.stdout(), "HELLO world\n");
    assert!(outcome.scripts()[0].starts_with("#!/bin/sh\n"));
    assert!(fixture.path("where.txt").exists(), "it runs in the recipe's directory");
}

#[test]
fn the_demo_python_recipe() {
    if common::skip_without_sh() {
        return;
    }
    if !have("python3") || !std::path::Path::new("/usr/bin/env").exists() {
        eprintln!("python3 not available; skipping");
        return;
    }
    let demo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/demo");
    let project = Project::load(&demo.join("jigfile"))
        .unwrap_or_else(|e| panic!("{}", common::render(&e.sources, &e.diagnostics)));
    let fixture = Fixture::new(&[]);
    let outcome =
        run_with(&project, invocation("greet").arg("name", "jig").arg("shout", true), &fixture.options(), true);
    outcome.assert_success();
    assert_eq!(outcome.stdout(), "HELLO JIG\n");
    let outcome = run_with(&project, invocation("greet"), &fixture.options(), true);
    assert_eq!(outcome.stdout(), "hello world\n");
}

#[test]
fn recipes_run_in_the_directory_of_their_file() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = Fixture::new(&[
        ("jigfile", "mod tools\nhere:\n    pwd\n[no-cd]\nstay:\n    pwd\n"),
        (
            "tools/mod.jig",
            "here:\n    pwd\n[no-cd]\nstay:\n    pwd\nwhere := `pwd`\nvar:\n    echo {{where}} {{module_dir()}} {{jigfile_dir()}} {{invocation_dir()}} {{jigfile()}}\n",
        ),
        ("elsewhere/x", ""),
    ]);
    let project = fixture.load();
    let elsewhere = fixture.path("elsewhere");
    let run = |recipe: &str| {
        let outcome = run_with(&project, invocation(recipe), &fixture.options_in(&elsewhere), true);
        outcome.assert_success();
        outcome.stdout().trim().to_string()
    };
    assert_eq!(run("here"), fixture.root.to_str().unwrap());
    assert_eq!(run("tools here"), fixture.path("tools").to_str().unwrap());
    // `[no-cd]` keeps the invocation directory.
    assert_eq!(run("stay"), elsewhere.to_str().unwrap());
    assert_eq!(run("tools stay"), elsewhere.to_str().unwrap());
    // Backticks run in the module's directory; the location functions agree.
    let tools = fixture.path("tools");
    assert_eq!(
        run("tools var"),
        format!(
            "{0} {0} {1} {2} {3}",
            tools.display(),
            fixture.root.display(),
            elsewhere.display(),
            fixture.path("jigfile").display()
        )
    );
}

// ---- dependencies ---------------------------------------------------------

#[test]
fn dependencies_run_first_in_order_depth_first() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(concat!(
        "all: lint test\n    echo all\n",
        "lint: setup\n    echo lint\n",
        "test: setup build\n    echo test\n",
        "build: generate\n    echo build\n",
        "generate:\n    echo generate\n",
        "setup:\n    echo setup\n",
    ));
    let outcome = fixture.run("all");
    outcome.assert_success();
    assert_eq!(outcome.order(), ["setup", "lint", "generate", "build", "test", "all"]);
    assert_eq!(outcome.stdout(), "setup\nlint\ngenerate\nbuild\ntest\nall\n");
    // Steps are numbered in execution order.
    let ids: Vec<u32> = outcome
        .events
        .iter()
        .filter_map(|e| match e {
            RunEvent::StepFinished { step: StepId(id), status, .. } => {
                assert_eq!(*status, StepStatus::Success);
                Some(*id)
            }
            _ => None,
        })
        .collect();
    assert_eq!(ids, [0, 1, 2, 3, 4, 5]);
}

#[test]
fn a_dependency_runs_once_per_set_of_arguments() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(concat!(
        "build(target = \"host\", --release):\n    echo \"build {{target}}\" {{--release}}\n",
        // Same recipe: default arguments three ways, then two other sets.
        "all: build (build) (build \"host\") (build \"arm\") (build --release) (build \"arm\") (build \"host\" --release=true) left right\n    echo all\n",
        "left: (build \"arm\")\n    echo left\n",
        "right: (build \"riscv\")\n    echo right\n",
    ));
    let outcome = fixture.run("all");
    outcome.assert_success();
    assert_eq!(outcome.stdout(), "build host\nbuild arm\nbuild host --release\nleft\nbuild riscv\nright\nall\n");
}

#[test]
fn the_invoked_recipe_takes_part_in_deduplication() {
    if common::skip_without_sh() {
        return;
    }
    // `a` depends on `b`, which depends on `c`; `a` also names `c` directly.
    let outcome = project("a: b c\n    echo a\nb: c\n    echo b\nc:\n    echo c\n").run("a");
    assert_eq!(outcome.order(), ["c", "b", "a"]);
}

#[test]
fn dependency_arguments_are_expressions_in_command_line_shape() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(concat!(
        "version := \"1.2\"\n",
        "push(image, --tag: string, --force, --cache: bool = true, --label: [string] = []):\n",
        "    echo \"{{image}} {{tag}} force=$force cache=$cache\" {{--label}}\n",
        "fmt(mode, files: [string]):\n    echo {{mode}}: {{files}}\n",
        "ship(name, --extra: [string] = [\"x y\"]): (push name --tag version --force --no-cache --label \"a\" --label=name --label extra) (fmt \"check\" name \"lit\" extra)\n",
        "    echo shipped\n",
    ));
    let outcome = fixture.run_invocation(invocation("ship").arg("name", "app"));
    outcome.assert_success();
    assert_eq!(
        outcome.stdout(),
        "app 1.2 force=true cache=false --label a --label app --label x y\ncheck: app lit x y\nshipped\n"
    );
    assert_eq!(
        outcome.scripts()[0],
        "echo \"${__jig_image} ${__jig_tag} force=$force cache=$cache\" --label \"${__jig_label_1}\" --label \
         \"${__jig_label_2}\" --label \"${__jig_label_3}\""
    );
    assert_eq!(
        outcome.given(0),
        ["__jig_image=app", "__jig_tag=1.2", "__jig_label_1=a", "__jig_label_2=app", "__jig_label_3=x y"]
    );
}

#[test]
fn dependency_arguments_are_validated_when_they_are_known() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(concat!(
        "deploy(env: \"dev\" | \"prod\", --replicas: int(1..4) = 1):\n    echo \"deploy {{env}} {{replicas}}\"\n",
        "ship(env, --n: int = 1): (deploy env --replicas n)\n    echo shipped\n",
    ));
    let outcome = fixture.run_invocation(invocation("ship").arg("env", "prod").arg("n", 2_i64));
    assert_eq!(outcome.stdout(), "deploy prod 2\nshipped\n");
    let outcome = fixture.run_invocation(invocation("ship").arg("env", "qa"));
    assert_eq!(outcome.error(), "jigfile:3:34: invalid value for `env`: expected one of dev, prod, got `qa`");
    assert!(outcome.steps().is_empty());
    let outcome = fixture.run_invocation(invocation("ship").arg("env", "dev").arg("n", 9_i64));
    assert_eq!(outcome.error(), "jigfile:3:49: invalid value for `--replicas`: 9 is not between 1 and 4");
}

#[test]
fn dependencies_reach_into_modules() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = Fixture::new(&[
        ("jigfile", "mod db\nname := \"root\"\nup: (db::migrate \"v2\") db::inner::deep\n    echo \"up {{name}}\"\n"),
        (
            "db/mod.jig",
            "mod inner\nname := \"db\"\nmigrate(to): prepare\n    echo \"migrate {{to}} in {{name}} $(basename \"$(pwd)\")\"\nprepare:\n    echo prepare\n",
        ),
        ("db/inner.jig", "name := \"inner\"\nalias d := deep\ndeep:\n    echo \"deep {{name}}\"\n"),
    ]);
    let outcome = fixture.run("up");
    outcome.assert_success();
    assert_eq!(outcome.order(), ["db prepare", "db migrate", "db inner deep", "up"]);
    // Each module has its own variables and its own directory.
    assert_eq!(outcome.stdout(), "prepare\nmigrate v2 in db db\ndeep inner\nup root\n");
    // Modules and aliases resolve in an invocation too.
    assert_eq!(fixture.run("db inner d").stdout(), "deep inner\n");
    assert_eq!(fixture.run("db migrate").error(), "missing required argument `to` for recipe `migrate`");
}

#[test]
fn a_failure_stops_the_run() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(concat!(
        "all: first second third\n    echo all >> ran.log\n",
        "first:\n    echo first >> ran.log\n",
        "second:\n    echo second >> ran.log\n    echo problem >&2\n    exit 3\n",
        "third:\n    echo third >> ran.log\n",
    ));
    let outcome = fixture.run("all");
    assert_eq!(outcome.status, StepStatus::Failed { code: 3 });
    assert_eq!(outcome.status.exit_code(), 3);
    assert_eq!(outcome.order(), ["first", "second"]);
    assert_eq!(outcome.stderr(), "problem\n");
    assert_eq!(std::fs::read_to_string(fixture.path("ran.log")).unwrap(), "first\nsecond\n");
    let statuses: Vec<&StepStatus> = outcome
        .events
        .iter()
        .filter_map(|e| match e {
            RunEvent::StepFinished { status, .. } => Some(status),
            _ => None,
        })
        .collect();
    assert_eq!(statuses, [&StepStatus::Success, &StepStatus::Failed { code: 3 }]);
}

#[cfg(unix)]
#[test]
fn a_signal_is_reported_as_such() {
    if common::skip_without_sh() {
        return;
    }
    let outcome = project("r:\n    kill -TERM $$\n").run("r");
    assert_eq!(outcome.status, StepStatus::Signaled { signal: 15 });
    assert_eq!(outcome.status.exit_code(), 143);
}

#[test]
fn a_recipe_without_a_body_is_still_a_step() {
    if common::skip_without_sh() {
        return;
    }
    let outcome = project("all: a b\na:\n    echo a\nb:\n").run("all");
    outcome.assert_success();
    assert_eq!(
        outcome.steps(),
        [("a".into(), "echo a".into()), ("b".into(), String::new()), ("all".into(), String::new())]
    );
}

// ---- rendering ------------------------------------------------------------

#[test]
fn interpolation_and_forwarding() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(concat!(
        "run(file, --jobs -j: int = 2, --tag -t: [string] = [], --verbose, --name: string = \"\", --mode: \"fast\" | \"slow\" = \"fast\", --filter: string = \"tr a-z A-Z\"):\n",
        "    printf '<%s>' {{file}} {{--jobs}} {{--tag}} {{--verbose}} {{--name}} {{--mode}}\n",
        "    echo; echo raw | {{{filter}}}\n",
        "    echo \"{{{{ stays\"\n",
    ));
    let call =
        invocation("run").arg("file", "my file's $HOME *.txt").arg("tag", list(&["a", "b c"])).arg("verbose", true);
    let outcome = fixture.run_invocation(call);
    outcome.assert_success();
    assert_eq!(
        outcome.scripts()[0],
        "printf '<%s>' \"${__jig_file}\" --jobs \"${__jig_jobs}\" --tag \"${__jig_tag_1}\" --tag \"${__jig_tag_2}\" \
         --verbose  --mode \"${__jig_mode}\"\necho; echo raw | tr a-z A-Z\necho \"{{ stays\""
    );
    assert_eq!(
        outcome.given(0),
        ["__jig_file=my file's $HOME *.txt", "__jig_jobs=2", "__jig_tag_1=a", "__jig_tag_2=b c", "__jig_mode=fast"]
    );
    // Interpolated values arrive as single words; the raw one is shell syntax.
    assert_eq!(
        outcome.stdout(),
        "<my file's $HOME *.txt><--jobs><2><--tag><a><--tag><b c><--verbose><--mode><fast>\nRAW\n{{ stays\n"
    );
}

#[test]
fn a_negatable_flag_is_forwarded_in_both_directions() {
    if common::skip_without_sh() {
        return;
    }
    // `cache` defaults to true and `color` to something only known per run
    // (true here): both accept `--no-...`. `verbose` and `quiet` do not.
    let fixture = project(concat!(
        "build(--cache: bool = true, --color: bool = env(\"JIG_TEST_SURELY_UNSET\", \"\") == \"\", --verbose, --quiet: bool = false):\n",
        "    echo cargo build {{--cache}} {{--color}} {{--verbose}} {{--quiet}}\n",
        "offline: (build --no-cache --verbose)\n",
    ));
    let project = fixture.load();
    let build = project.schema().recipe(&["build"]).unwrap();
    let negatable: Vec<&str> = build.params.iter().filter(|p| p.negatable).map(|p| p.name.as_str()).collect();
    assert_eq!(negatable, ["cache", "color"]);

    let script = |call: Invocation| run_with(&project, call, &fixture.options(), true).scripts().remove(0);
    assert_eq!(script(invocation("build")), "echo cargo build --cache --color  ");
    let off = invocation("build").arg("cache", false).arg("color", false).arg("verbose", false).arg("quiet", false);
    assert_eq!(script(off), "echo cargo build --no-cache --no-color  ");
    let on = invocation("build").arg("cache", true).arg("color", true).arg("verbose", true).arg("quiet", true);
    assert_eq!(script(on), "echo cargo build --cache --color --verbose --quiet");
    assert_eq!(script(invocation("offline")), "echo cargo build --no-cache --color --verbose ");
}

#[test]
fn string_literals_substitute_without_quoting() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(
        "who := \"big world\"\nr(--n: int = 2):\n    echo {{\"hello {{who}} x{{n + 1}}\"}}\n    echo {{'raw {{who}}'}}\n",
    );
    let outcome = fixture.run("r");
    assert_eq!(outcome.scripts()[0], "echo \"${__jig_1}\"\necho \"${__jig_2}\"");
    assert_eq!(outcome.given(0), ["__jig_1=hello big world x3", "__jig_2=raw {{who}}"]);
    assert_eq!(outcome.stdout(), "hello big world x3\nraw {{who}}\n");
}

#[test]
fn backticks_in_bodies_and_variables() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(concat!(
        "set shell := [\"sh\", \"-c\"]\n",
        "name := \"it's\"\n",
        "count := `printf '%s' {{name}} | wc -c`\n",
        "r:\n    echo {{trim(count)}} {{`echo \"two  words\"`}}\n",
    ));
    let outcome = fixture.run("r");
    outcome.assert_success();
    assert_eq!(outcome.scripts()[0], "echo \"${__jig_1}\" \"${__jig_2}\"");
    assert_eq!(outcome.given(0), ["__jig_1=4", "__jig_2=two  words"]);
    assert_eq!(outcome.stdout(), "4 two  words\n");
}

#[test]
fn evaluation_errors_carry_their_location() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = Fixture::new(&[
        (
            "jigfile",
            "mod sub\nrev := `echo oops >&2; exit 4`\nr:\n    echo {{rev}}\ns:\n    echo before\n    echo {{error(\"stop: \" + os())}}\n",
        ),
        ("sub/tasks.jig", ""),
        ("sub/mod.jig", "t(x):\n    echo {{len(x) + missing_at_runtime(x)}}\n"),
    ]);
    // (The module would not load; it is replaced below.)
    fixture.write("sub/mod.jig", "t(x):\n    echo {{uppercase(x) / [x]}}\n");
    let project = fixture.load();
    let run = |recipe: &str, dir: &std::path::Path| {
        let call = if recipe == "sub t" { invocation(recipe).arg("x", "v") } else { invocation(recipe) };
        run_with(&project, call, &fixture.options_in(dir), true)
    };
    let outcome = run("r", &fixture.root);
    assert_eq!(outcome.error(), "jigfile:2:8: backtick command failed with exit code 4: oops");
    assert!(outcome.steps().is_empty(), "a step that cannot be rendered does not start");
    assert_eq!(run("s", &fixture.root).error(), format!("jigfile:7:12: stop: {}", std::env::consts::OS));
    assert_eq!(run("sub t", &fixture.root).error(), "sub/mod.jig:2:27: `/` needs a path, got a list");
    // Paths are shown relative to the invocation directory when inside it.
    assert_eq!(run("sub t", &fixture.path("sub")).error(), "mod.jig:2:27: `/` needs a path, got a list");
    let elsewhere = tempfile::tempdir().unwrap();
    assert_eq!(
        run("sub t", elsewhere.path()).error(),
        format!("{}:2:27: `/` needs a path, got a list", fixture.path("sub/mod.jig").display())
    );
}

// ---- confirmation ---------------------------------------------------------

const CONFIRM: &str = concat!(
    "version := \"1.4\"\n",
    "[confirm(\"Deploy {{version}} to {{env}}?\")]\n",
    "deploy(env): build\n    echo \"deploying to {{env}}\"\n",
    "build:\n    echo building\n",
    "[confirm]\n",
    "clean:\n    echo cleaning\n",
    "all: build clean\n    echo all\n",
);

#[test]
fn confirm_accepted() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(CONFIRM);
    let outcome = run_with(&fixture.load(), invocation("deploy").arg("env", "prod"), &fixture.options(), true);
    outcome.assert_success();
    assert_eq!(outcome.confirms.len(), 1);
    assert_eq!(outcome.confirms[0].recipe, ["deploy"]);
    assert_eq!(outcome.confirms[0].message, "Deploy 1.4 to prod?");
    assert_eq!(outcome.order(), ["build", "deploy"]);
}

#[test]
fn confirm_declined() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(CONFIRM);
    let outcome = run_with(&fixture.load(), invocation("deploy").arg("env", "prod"), &fixture.options(), false);
    assert_eq!(outcome.error(), "recipe `deploy` was not confirmed");
    assert_eq!(outcome.confirms.len(), 1);
    // Asked before the dependencies: nothing ran at all.
    assert!(outcome.steps().is_empty());
    assert_eq!(outcome.events.len(), 1, "only RunFinished");
}

#[test]
fn confirm_default_message_and_dependencies() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(CONFIRM);
    let outcome = run_with(&fixture.load(), invocation("clean"), &fixture.options(), true);
    assert_eq!(outcome.confirms[0].message, "Run `clean`?");
    // A `[confirm]` dependency asks when its turn comes; declining stops there.
    let outcome = run_with(&fixture.load(), invocation("all"), &fixture.options(), false);
    assert_eq!(outcome.error(), "recipe `clean` was not confirmed");
    assert_eq!(outcome.order(), ["build"]);
    assert_eq!(outcome.confirms.len(), 1);
    assert_eq!(outcome.confirms[0].recipe, ["clean"]);
}

#[test]
fn bad_arguments_are_reported_before_asking() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(CONFIRM);
    let outcome = run_with(&fixture.load(), invocation("deploy"), &fixture.options(), true);
    assert_eq!(outcome.error(), "missing required argument `env` for recipe `deploy`");
    assert!(outcome.confirms.is_empty());
}

// ---- dry run --------------------------------------------------------------

#[test]
fn dry_run_renders_without_running() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(concat!(
        "stamp := `echo x >> backticks.log; echo evaluated`\n",
        "[confirm]\n",
        "deploy(env, --force): build\n    touch deployed-{{env}}\n    echo {{stamp}} {{--force}}\n",
        "build:\n    touch built\n    exit 1\n",
    ));
    let project = fixture.load();
    let mut options = fixture.options();
    options.dry_run = true;
    let outcome = run_with(&project, invocation("deploy").arg("env", "prod").arg("force", true), &options, false);
    outcome.assert_success();
    assert_eq!(
        outcome.steps(),
        [
            ("build".to_string(), "touch built\nexit 1".to_string()),
            ("deploy".to_string(), "touch deployed-\"${__jig_env}\"\necho \"${__jig_stamp}\" --force".to_string())
        ]
    );
    // With the values that the scripts would be given.
    assert!(outcome.given(0).is_empty());
    assert_eq!(outcome.given(1), ["__jig_env=prod", "__jig_stamp=evaluated"]);
    // Nothing ran, nobody was asked, and no output was produced...
    assert!(!fixture.path("built").exists());
    assert!(!fixture.path("deployed-prod").exists());
    assert!(outcome.confirms.is_empty());
    assert_eq!(outcome.stdout(), "");
    assert_eq!(outcome.events.len(), 5, "two steps started and finished, then RunFinished");
    // ...but backticks were evaluated to render the script.
    assert_eq!(std::fs::read_to_string(fixture.path("backticks.log")).unwrap(), "x\n");
    // Arguments are still validated.
    let outcome = run_with(&project, invocation("deploy"), &options, false);
    assert_eq!(outcome.error(), "missing required argument `env` for recipe `deploy`");
}

// ---- paths ----------------------------------------------------------------

#[test]
fn path_parameters_are_checked_against_the_invocation_directory() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = Fixture::new(&[
        (
            "jigfile",
            "r(--any: path = \"\", --exists: path(exists) = \"\", --file: path(file) = \"\", --dir: path(dir) = \"\", --files: [path(file)] = []):\n    echo ok\n",
        ),
        ("work/data.txt", ""),
        ("work/sub/x", ""),
    ]);
    let project = fixture.load();
    let work = fixture.path("work");
    let run = |name: &str, value: Value| {
        run_with(&project, invocation("r").arg(name, value), &fixture.options_in(&work), true)
    };
    run("any", "no/such/thing".into()).assert_success();
    run("exists", "data.txt".into()).assert_success();
    run("exists", "sub".into()).assert_success();
    run("file", "data.txt".into()).assert_success();
    run("file", "../work/data.txt".into()).assert_success();
    run("file", work.join("data.txt").to_str().unwrap().into()).assert_success();
    run("dir", "sub".into()).assert_success();
    run("files", list(&["data.txt", "sub/x"])).assert_success();

    assert_eq!(run("exists", "nope".into()).error(), "invalid value for `--exists`: `nope` does not exist");
    assert_eq!(run("file", "nope.txt".into()).error(), "invalid value for `--file`: `nope.txt` does not exist");
    assert_eq!(run("file", "sub".into()).error(), "invalid value for `--file`: `sub` is not a file");
    assert_eq!(run("dir", "data.txt".into()).error(), "invalid value for `--dir`: `data.txt` is not a directory");
    assert_eq!(run("files", list(&["data.txt", "gone"])).error(), "invalid value for `--files`: `gone` does not exist");
    // Relative to the invocation directory, not to the jigfile.
    assert_eq!(run("file", "jigfile".into()).error(), "invalid value for `--file`: `jigfile` does not exist");
    // An empty path is no path: it does not exist either.
    assert_eq!(
        run("file", "".into()).error(),
        "invalid value for `--file`: the path is empty\nhelp: give the path of an existing file"
    );
    assert_eq!(
        run("exists", "".into()).error(),
        "invalid value for `--exists`: the path is empty\nhelp: give the path of an existing file or directory"
    );
    assert_eq!(
        run("dir", "".into()).error(),
        "invalid value for `--dir`: the path is empty\nhelp: give the path of an existing directory"
    );
    assert_eq!(
        run("files", list(&["data.txt", ""])).error(),
        "invalid value for `--files`: the path is empty\nhelp: give the path of an existing file"
    );
    // A plain `path` asks nothing of the filesystem, so anything goes.
    run("any", "".into()).assert_success();
}

#[test]
fn an_empty_path_is_only_accepted_as_a_default() {
    if common::skip_without_sh() {
        return;
    }
    // `= ""` is how a recipe says that the path is optional.
    let fixture = project(concat!(
        "show(--config: path(file) = \"\", --also: [path(exists)] = [\"\"]):\n",
        "    echo \"config=[{{config}}]\"\n",
        "fine: show (show --config \"jigfile\")\n",
        "bad: (show --config \"\")\n",
        "forwarded(--config: path(file) = \"\"): (show --config config)\n",
    ));
    assert_eq!(fixture.run("show").stdout(), "config=[]\n");
    assert_eq!(fixture.run("fine").stdout(), "config=[]\nconfig=[jigfile]\n");
    // Written out as a dependency's argument it is a value like any other,
    assert_eq!(
        fixture.run("bad").error(),
        "jigfile:4:21: invalid value for `--config`: the path is empty\nhelp: give the path of an existing file"
    );
    // also when it started life as another recipe's default.
    assert_eq!(
        fixture.run("forwarded").error(),
        "jigfile:5:54: invalid value for `--config`: the path is empty\nhelp: give the path of an existing file"
    );
    assert_eq!(
        fixture.run_invocation(invocation("show").arg("config", "")).error(),
        "invalid value for `--config`: the path is empty\nhelp: give the path of an existing file"
    );
}

#[test]
fn supplied_paths_still_work_after_the_recipe_changes_directory() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = Fixture::new(&[
        (
            "jigfile",
            "show(file: path(file), --also: [path] = [], --config: path = \"conf.toml\"):\n    cat {{file}}\n    echo {{also}} {{config}}\n[no-cd]\nstay(file: path):\n    echo {{file}}\n",
        ),
        ("work/data.txt", "contents\n"),
    ]);
    let project = fixture.load();
    let work = fixture.path("work");
    // Invoked from a subdirectory: the recipe runs in the jigfile's
    // directory, so what the user typed is made absolute.
    let call = invocation("show").arg("file", "data.txt").arg("also", list(&["./a", "../b", "/abs/c"]));
    let outcome = run_with(&project, call.clone(), &fixture.options_in(&work), true);
    outcome.assert_success();
    assert_eq!(
        outcome.stdout(),
        format!("contents\n{} {} /abs/c conf.toml\n", work.join("a").display(), fixture.path("b").display())
    );
    assert_eq!(outcome.scripts()[0].lines().next().unwrap(), "cat \"${__jig_file}\"");
    assert_eq!(outcome.given(0)[0], format!("__jig_file={}", work.join("data.txt").display()));
    // Invoked from the recipe's own directory, nothing needs rewriting.
    let outcome = run_with(&project, invocation("show").arg("file", "work/data.txt"), &fixture.options(), true);
    assert_eq!(outcome.stdout(), "contents\nconf.toml\n");
    // Nor with `[no-cd]`, which stays where the user is.
    let outcome = run_with(&project, invocation("stay").arg("file", "data.txt"), &fixture.options_in(&work), true);
    assert_eq!(outcome.stdout(), "data.txt\n");
}

#[test]
fn default_paths_are_relative_to_where_the_recipe_runs() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = Fixture::new(&[
        (
            "jigfile",
            "show(--config: path(file) = \"conf.toml\"):\n    cat {{config}}\ndep: (show --config \"other.toml\")\nbad: (show --config \"missing.toml\")\n",
        ),
        ("conf.toml", "main\n"),
        ("other.toml", "other\n"),
        ("work/x", ""),
    ]);
    let project = fixture.load();
    let work = fixture.path("work");
    let run = |recipe: &str| run_with(&project, invocation(recipe), &fixture.options_in(&work), true);
    assert_eq!(run("show").stdout(), "main\n");
    assert_eq!(run("dep").stdout(), "other\n");
    // (The jigfile is outside the invocation directory, so its path is shown in full.)
    assert_eq!(
        run("bad").error(),
        format!(
            "{}:4:21: invalid value for `--config`: `missing.toml` does not exist",
            fixture.path("jigfile").display()
        )
    );
}

#[test]
fn a_path_that_looks_like_an_option_is_made_unmistakable() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = Fixture::new(&[
        (
            "jigfile",
            concat!(
                "show(file: path, --also: [path] = [], --conf: path = \"-default\", --text: string = \"-n\"):\n",
                "    printf '%s|' {{file}} \"$file\" \"{{file}}\" {{also}} \"$also\" {{--conf}} \"$conf\" {{text}}\n",
            ),
        ),
        ("work/x", ""),
    ]);
    let project = fixture.load();
    let call = invocation("show").arg("file", "-la").arg("also", list(&["-x", "y", "/abs/-z", "--", "./-ok"]));
    let outcome = run_with(&project, call.clone(), &fixture.options(), true);
    outcome.assert_success();
    // `ls {{file}}` must not hand `-la` to `ls` as options. The script and
    // the environment see the same thing; only paths are touched.
    assert_eq!(
        outcome.stdout(),
        "./-la|./-la|./-la|./-x|y|/abs/-z|./--|./-ok|./-x\ny\n/abs/-z\n./--\n./-ok|--conf|./-default|./-default|-n|"
    );
    // Typed in another directory, it becomes absolute anyway.
    let outcome =
        run_with(&project, invocation("show").arg("file", "-la"), &fixture.options_in(&fixture.path("work")), true);
    assert!(outcome.stdout().starts_with(&format!("{}|", fixture.path("work/-la").display())), "{}", outcome.stdout());
}

// ---- choices --------------------------------------------------------------

const CHOICES: &str = concat!(
    "envs := [\"dev\", \"staging\", \"prod\"]\n",
    "deploy(\n",
    "    env: choices(envs),\n",
    "    --branch: choices(`echo x >> choices.log; printf 'main\\n\\ndevelop\\nfeature/login\\n'`) = \"main\",\n",
    "    --regions: [choices(\"eu\\nus\")] = [],\n",
    "    --level: \"low\" | \"high\" = \"low\",\n",
    "    --flag,\n",
    "    --count: int = 1,\n",
    "): (build --branch branch)\n",
    "    echo \"{{env}} {{branch}} {{regions}}\"\n",
    "build(--branch: choices(`printf 'main\\ndevelop\\n'`) = \"main\"):\n",
    "    echo \"build {{branch}}\"\n",
);

#[test]
fn choices_are_validated() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(CHOICES);
    let call = invocation("deploy").arg("env", "prod").arg("branch", "develop").arg("regions", list(&["eu", "us"]));
    let outcome = fixture.run_invocation(call);
    outcome.assert_success();
    assert_eq!(outcome.stdout(), "build develop\nprod develop eu us\n");

    let error = |call: Invocation| {
        let outcome = fixture.run_invocation(call);
        assert!(outcome.steps().is_empty());
        outcome.error().to_string()
    };
    assert_eq!(
        error(invocation("deploy").arg("env", "prd")),
        "invalid value for `env`: `prd` is not one of the allowed values\nhelp: did you mean `prod`?"
    );
    assert_eq!(
        error(invocation("deploy").arg("env", "qa")),
        "invalid value for `env`: `qa` is not one of the allowed values\nhelp: expected one of dev, staging, prod"
    );
    assert_eq!(
        error(invocation("deploy").arg("env", "dev").arg("branch", "mian")),
        "invalid value for `--branch`: `mian` is not one of the allowed values\nhelp: did you mean `main`?"
    );
    assert_eq!(
        error(invocation("deploy").arg("env", "dev").arg("regions", list(&["eu", "asia"]))),
        "invalid value for `--regions`: `asia` is not one of the allowed values\nhelp: expected one of eu, us"
    );
    // The dependency has its own, narrower list.
    assert_eq!(
        error(invocation("deploy").arg("env", "dev").arg("branch", "feature/login")),
        "jigfile:9:20: invalid value for `--branch`: `feature/login` is not one of the allowed values\nhelp: expected one of main, develop"
    );
}

#[test]
fn defaults_are_checked_against_choices_too() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project("r(--branch: choices([\"main\", \"dev\"]) = \"trunk\"):\n    echo {{branch}}\n");
    assert_eq!(
        fixture.run("r").error(),
        "jigfile:1:40: invalid value for `--branch`: `trunk` is not one of the allowed values\nhelp: expected one of main, dev"
    );
}

#[test]
fn a_failing_choices_command_is_an_error() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project("r(--branch: choices(`echo nope >&2; exit 2`) = \"x\"):\n    echo {{branch}}\n");
    assert_eq!(fixture.run("r").error(), "jigfile:1:21: backtick command failed with exit code 2: nope");
    let error = fixture.load().choices(&["r".to_string()], "branch", &fixture.options()).unwrap_err();
    assert_eq!(error, "jigfile:1:21: backtick command failed with exit code 2: nope");
}

#[test]
fn project_choices_lists_the_accepted_values() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(CHOICES);
    let project = fixture.load();
    let options = fixture.options();
    let choices = |param: &str| project.choices(&["deploy".to_string()], param, &options);
    assert_eq!(choices("env").unwrap(), ["dev", "staging", "prod"]);
    // Lines of a command's output; blank lines are dropped.
    assert_eq!(choices("branch").unwrap(), ["main", "develop", "feature/login"]);
    assert_eq!(choices("regions").unwrap(), ["eu", "us"]);
    assert_eq!(choices("level").unwrap(), ["low", "high"]);
    assert_eq!(choices("flag").unwrap(), ["true", "false"]);
    assert_eq!(choices("count").unwrap(), Vec::<String>::new());
    assert_eq!(choices("nope").unwrap_err(), "recipe `deploy` has no parameter `nope`");
    assert_eq!(project.choices(&["nope".to_string()], "env", &options).unwrap_err(), "unknown recipe `nope`");
    assert_eq!(project.choices(&["build".to_string()], "branch", &options).unwrap(), ["main", "develop"]);
}

// ---- secrets --------------------------------------------------------------

const SECRET: &str = "s3cr3t-hunter2-value";

#[test]
fn secrets_reach_the_script_only_through_the_environment() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(concat!(
        "login(user, --token: secret, --pins: [secret] = []): (audit --token2 \"from-dependency-",
        "s3cr3t",
        "\")\n",
        "    test \"${#token}\" = 20 && echo \"token ok for {{user}}\"\n",
        "    echo \"pins: $(echo \"$pins\" | wc -l)\"\n",
        "audit(--token2: secret):\n",
        "    test -n \"$token2\" && echo audited\n",
    ));
    let call = invocation("login").arg("user", "ada").arg("token", SECRET).arg("pins", list(&["1111-pin", "2222-pin"]));
    let outcome = fixture.run_invocation(call);
    outcome.assert_success();
    assert_eq!(outcome.stdout().replace(' ', ""), "audited\ntokenokforada\npins:2\n");
    let everything = outcome.everything();
    for secret in [SECRET, "1111-pin", "2222-pin"] {
        assert!(!everything.contains(secret), "a secret leaked into: {everything}");
    }
}

#[test]
fn secrets_stay_out_of_error_messages() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(concat!(
        "login(--token: secret, --pins: [secret] = [], --n: int = 1):\n",
        "    echo ok\n",
        "[confirm]\n",
        "sure(--token: secret):\n    exit 1\n",
        "broken(--token: secret):\n    echo {{error(\"failed\")}}\n",
        "failing(--token: secret):\n    echo \"about to fail\" >&2\n    exit 7\n",
    ));
    let project = fixture.load();
    let attempts = [
        // A value of the wrong shape for a secret.
        (invocation("login").arg("token", list(&[SECRET])), false),
        (invocation("login").arg("token", SECRET).arg("pins", Value::List(vec![list(&[SECRET])])), false),
        // Another parameter is wrong while a secret is bound.
        (invocation("login").arg("token", SECRET).arg("n", "x"), false),
        (invocation("login").arg("token", SECRET).arg("nope", 1_i64), false),
        // Declined, failed to render, failed to run.
        (invocation("sure").arg("token", SECRET), false),
        (invocation("sure").arg("token", SECRET), true),
        (invocation("broken").arg("token", SECRET), true),
        (invocation("failing").arg("token", SECRET), true),
    ];
    for (call, answer) in attempts {
        let outcome = run_with(&project, call.clone(), &fixture.options(), answer);
        assert!(!outcome.status.is_success(), "{call:?}");
        let everything = outcome.everything();
        assert!(!everything.contains(SECRET), "a secret leaked into: {everything}");
    }
    let outcome = run_with(&project, invocation("login").arg("token", list(&[SECRET])), &fixture.options(), true);
    assert_eq!(outcome.error(), "invalid value for `--token`: not a valid secret value");
}

#[test]
fn a_secret_default_from_the_environment() {
    if common::skip_without_sh() {
        return;
    }
    // PATH stands in for a token: it is always set and never printed here.
    let fixture = project("r(--token: secret = env(\"PATH\")):\n    test \"$token\" = \"$PATH\" && echo same\n");
    let outcome = fixture.run("r");
    outcome.assert_success();
    assert_eq!(outcome.stdout(), "same\n");
    assert!(!outcome.everything().contains(&std::env::var("PATH").unwrap()));
}

// ---- invocation -----------------------------------------------------------

#[test]
fn unknown_recipes_and_modules() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = Fixture::new(&[
        ("jigfile", "mod db\nalias b := build\nbuild:\n    echo build\n"),
        ("db.jig", "migrate:\n    echo migrate\n"),
    ]);
    let error = |recipe: &str| fixture.run(recipe).error().to_string();
    assert_eq!(error("biuld"), "unknown recipe `biuld`\nhelp: did you mean `build`?");
    assert_eq!(error("zzz"), "unknown recipe `zzz`");
    assert_eq!(error("db migrat"), "unknown recipe `db migrat`\nhelp: did you mean `migrate`?");
    assert_eq!(error("dbb migrate"), "unknown module `dbb`\nhelp: did you mean `db`?");
    assert_eq!(error("build extra"), "unknown module `build`");
    assert_eq!(error("db"), "module `db` has no `[default]` recipe; name a recipe to run");
    assert_eq!(error(""), "no recipe was named and the jigfile has no `[default]` recipe");
    // Every failure still ends with RunFinished (checked by the helper).
    assert_eq!(fixture.run("b").stdout(), "build\n");
}

#[test]
fn a_module_path_runs_its_default_recipe() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = Fixture::new(&[
        ("jigfile", "mod db\n[default]\ncheck: build\n    echo check\nbuild:\n    echo build\n"),
        ("db.jig", "[default]\nstatus:\n    echo status\n"),
    ]);
    assert_eq!(fixture.run("").order(), ["build", "check"]);
    assert_eq!(fixture.run("db").order(), ["db status"]);
}

#[test]
fn the_demo_project_runs() {
    if common::skip_without_sh() {
        return;
    }
    let demo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/demo").canonicalize().unwrap();
    if !have("bash") {
        eprintln!("bash not available; skipping");
        return;
    }
    let project = Project::load(&demo.join("jigfile"))
        .unwrap_or_else(|e| panic!("{}", common::render(&e.sources, &e.diagnostics)));
    let fixture = Fixture::new(&[]);
    let options = fixture.options_in(&demo);
    let run = |call: Invocation, answer: bool| run_with(&project, call, &options, answer);

    let outcome = run(invocation("b").arg("release", true), true);
    outcome.assert_success();
    assert_eq!(outcome.stdout(), format!("building 1.4.2 for {} --release\n", std::env::consts::OS));

    let call = invocation("deploy")
        .arg("env", "staging")
        .arg("replicas", 4_i64)
        .arg("tag", list(&["v1", "release candidate"]))
        .arg("dry-run", true);
    let outcome = run(call, true);
    outcome.assert_success();
    assert_eq!(outcome.confirms[0].message, "Deploy 1.4.2 to staging?");
    assert_eq!(outcome.order(), ["build", "build", "test", "deploy"]);
    let cpus = std::thread::available_parallelism().unwrap().get();
    assert_eq!(outcome.scripts()[2], "echo \"testing\" \"${__jig_filter}\" --jobs \"${__jig_jobs}\" ");
    assert_eq!(outcome.given(2), ["__jig_filter=".to_string(), format!("__jig_jobs={cpus}")]);
    assert_eq!(
        outcome.scripts()[3],
        "echo \"deploying to $env on ${__jig_branch}\" --replicas \"${__jig_replicas}\" --tag \"${__jig_tag_1}\" \
         --tag \"${__jig_tag_2}\" --dry-run\nif [ -n \"$token\" ]; then echo \"token supplied\"; fi"
    );
    assert_eq!(
        outcome.given(3),
        ["__jig_branch=main", "__jig_replicas=4", "__jig_tag_1=v1", "__jig_tag_2=release candidate"]
    );
    assert!(
        outcome
            .stdout()
            .ends_with("deploying to staging on main --replicas 4 --tag v1 --tag release candidate --dry-run\n")
    );
    // The `[default]` recipe, as bare `jig` runs it.
    let outcome = run(invocation(""), true);
    outcome.assert_success();
    assert_eq!(outcome.order(), ["build", "test", "check"]);

    let outcome = run(invocation("test").arg("filter", "parser").arg("jobs", 4_i64).arg("nocapture", true), true);
    outcome.assert_success();
    assert_eq!(outcome.order(), ["build", "test"]);
    assert_eq!(outcome.scripts()[1], "echo \"testing\" \"${__jig_filter}\" --jobs \"${__jig_jobs}\" --nocapture");
    assert_eq!(outcome.given(1), ["__jig_filter=parser", "__jig_jobs=4"]);
    assert_eq!(outcome.stdout().lines().last(), Some("testing parser --jobs 4 --nocapture"));

    let outcome = run(invocation("clean"), false);
    assert_eq!(outcome.error(), "recipe `clean` was not confirmed");
    let outcome = run(invocation("clean"), true);
    assert_eq!(outcome.stdout(), format!("removing out/{}\n", std::env::consts::OS));

    let outcome = run(invocation("db seed").arg("files", list(&["db.jig"])), true);
    outcome.assert_success();
    assert_eq!(outcome.order(), ["db migrate", "db seed"]);
    assert_eq!(
        outcome.stdout(),
        "migrating postgres://localhost/demo to latest (dev) \nseeding from db.jig\n".replace("(dev) \n", "(dev)\n")
    );

    let outcome = run(invocation("docker push").arg("tag", "v2"), true);
    assert_eq!(
        outcome.stdout(),
        "docker build -t registry.example.com/demo:v2\ndocker push registry.example.com/demo:v2\n"
    );
    let outcome = run(invocation("_setup"), true);
    assert_eq!(outcome.stdout(), "internal setup\n");
    assert_eq!(project.choices(&["deploy".to_string()], "branch", &options).unwrap(), ["main", "develop"]);
}

// ---- stdio and cancellation -----------------------------------------------

#[test]
fn capture_mode_reports_output_as_events() {
    if common::skip_without_sh() {
        return;
    }
    let outcome = project(
        "r:\n    echo out\n    echo err >&2\n    if read line; then echo \"read $line\"; else echo \"no input\"; fi\n",
    )
    .run("r");
    outcome.assert_success();
    assert_eq!(outcome.stdout(), "out\nno input\n");
    assert_eq!(outcome.stderr(), "err\n");
}

#[test]
fn inherit_mode_emits_no_output_events() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project("r:\n    echo inherited > out.txt\n");
    let mut options = fixture.options();
    options.stdio = StdioMode::Inherit;
    let outcome = run_with(&fixture.load(), invocation("r"), &options, true);
    outcome.assert_success();
    assert_eq!(outcome.events.len(), 3, "StepStarted, StepFinished, RunFinished");
    assert_eq!(std::fs::read_to_string(fixture.path("out.txt")).unwrap(), "inherited\n");
}

#[test]
fn cancelling_stops_the_step_and_the_run() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(
        "all: slow after\nslow:\n    echo started\n    sleep 30\n    echo unreachable\nafter:\n    echo after\n",
    );
    let project = fixture.load();
    let options = fixture.options();
    let cancel = options.cancel.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        cancel.cancel();
    });
    let started = Instant::now();
    let outcome = run_with(&project, invocation("all"), &options, true);
    canceller.join().unwrap();
    assert_eq!(outcome.status, StepStatus::Cancelled);
    assert_eq!(outcome.status.exit_code(), 130);
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    assert_eq!(outcome.order(), ["slow"]);
    assert_eq!(outcome.stdout(), "started\n");
    assert!(outcome.events.iter().any(|e| matches!(e, RunEvent::StepFinished { status: StepStatus::Cancelled, .. })));
}

#[test]
fn a_cancelled_token_prevents_anything_from_starting() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project("stamp := `sleep 30`\nr:\n    touch ran {{stamp}}\ns:\n    touch ran\n");
    let project = fixture.load();
    let options = fixture.options();
    options.cancel.cancel();
    for recipe in ["r", "s"] {
        let started = Instant::now();
        let outcome = run_with(&project, invocation(recipe), &options, true);
        assert_eq!(outcome.status, StepStatus::Cancelled, "{recipe}");
        assert!(outcome.steps().is_empty());
        assert!(started.elapsed() < Duration::from_secs(5));
    }
    assert!(!fixture.path("ran").exists());
}

#[test]
fn cancelling_during_a_backtick_is_a_cancel_not_an_error() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project("slow := `sleep 30; echo done`\nr:\n    echo {{slow}}\n");
    let project = fixture.load();
    let options = fixture.options();
    let cancel = options.cancel.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        cancel.cancel();
    });
    let started = Instant::now();
    let outcome = run_with(&project, invocation("r"), &options, true);
    canceller.join().unwrap();
    assert_eq!(outcome.status, StepStatus::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
}

#[test]
fn a_project_can_run_on_several_threads_at_once() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project("stamp := `echo x >> evaluations.log; echo ok`\nr(n: int):\n    echo \"{{stamp}} {{n}}\"\n");
    let project = Arc::new(fixture.load());
    let options = fixture.options();
    let handles: Vec<_> = (0..8_i64)
        .map(|n| {
            let project = Arc::clone(&project);
            let options = options.clone();
            std::thread::spawn(move || -> Outcome { run_with(&project, invocation("r").arg("n", n), &options, true) })
        })
        .collect();
    for (n, handle) in handles.into_iter().enumerate() {
        let outcome = handle.join().unwrap();
        outcome.assert_success();
        assert_eq!(outcome.stdout(), format!("ok {n}\n"));
    }
    // Variables are memoised per run, not per project.
    assert_eq!(std::fs::read_to_string(fixture.path("evaluations.log")).unwrap().lines().count(), 8);
}

// ---- limits ---------------------------------------------------------------

#[test]
fn absurdly_deep_chains_are_errors_not_crashes() {
    if common::skip_without_sh() {
        return;
    }
    // 3000 recipes, each depending on the next.
    let mut source = String::new();
    for i in 0..3000 {
        source.push_str(&format!("r{i}: r{}\n", i + 1));
    }
    source.push_str("r3000:\n    echo bottom\n");
    let fixture = project(&source);
    let outcome = fixture.run("r0");
    assert_eq!(outcome.error(), "dependencies are nested more than 100 levels deep at `r101`");
    assert!(outcome.steps().is_empty());
    assert_eq!(fixture.run("r2950").stdout(), "bottom\n");

    // 3000 variables, each defined through the next: found at load time.
    let mut source = String::new();
    for i in 0..3000 {
        source.push_str(&format!("v{i} := v{} + \"x\"\n", i + 1));
    }
    source.push_str("v3000 := \"end\"\nr:\n    echo {{v0}}\n");
    let problem = project(&source).load_err().only();
    assert_eq!(problem.message, "variable `v101` is defined through too many other variables");
    assert_eq!(problem.labels, [("v101".to_string(), "too deep".to_string())]);
    assert_eq!(problem.lines, [101]);
    assert_eq!(problem.help(), "at most 100 variables may build on one another");

    // Hidden from load-time evaluation behind backticks, it is found when run.
    let mut source = String::new();
    for i in 0..300 {
        source.push_str(&format!("v{i} := `echo x` + v{}\n", i + 1));
    }
    source.push_str("v300 := \"end\"\nr:\n    echo {{v0}}\ns:\n    echo {{v250}}\n");
    let fixture = project(&source);
    assert_eq!(
        fixture.run("r").error(),
        "jigfile:100:19: variable `v100` is defined through too many other variables\nhelp: at most 100 variables may build on one another"
    );
    assert_eq!(fixture.run("s").stdout(), format!("{}end\n", "x".repeat(50)));
}
