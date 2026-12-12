//! Semantic checks: every rule DESIGN.md states, with the message and the
//! source text each label points at.

mod common;

use common::{Fixture, Problems, only_error, project};
use jig_model::Severity;

// ---- names ----------------------------------------------------------------

#[test]
fn duplicate_recipe() {
    let problem = only_error("build:\n    echo one\n\ntest:\n\nbuild:\n    echo two\n");
    assert_eq!(problem.message, "recipe `build` is defined more than once");
    assert_eq!(
        problem.labels,
        [("build".into(), "redefined here".into()), ("build".into(), "first defined here".into())]
    );
    assert_eq!(problem.lines, [6, 1]);
}

#[test]
fn duplicate_variable() {
    let problem = only_error("export v := \"1\"\nexport v := \"2\"\n");
    assert_eq!(problem.message, "variable `v` is defined more than once");
    assert_eq!(problem.label_texts(), ["v", "v"]);
    assert_eq!(problem.lines, [2, 1]);
}

#[test]
fn duplicate_alias() {
    let problem = only_error("alias b := build\nalias b := build\nbuild:\n");
    assert_eq!(problem.message, "alias `b` is defined more than once");
    assert_eq!(problem.label_texts(), ["b", "b"]);
    assert_eq!(problem.lines, [2, 1]);
}

#[test]
fn duplicate_module() {
    let fixture = Fixture::new(&[("jigfile", "mod db\nmod db\n"), ("db.jig", "a:\n")]);
    let problem = fixture.load_err().only();
    assert_eq!(problem.message, "module `db` is defined more than once");
    assert_eq!(problem.label_texts(), ["db", "db"]);
    assert_eq!(problem.lines, [2, 1]);
}

#[test]
fn duplicate_parameter() {
    let problem = only_error("build(target, --target: string = \"x\"):\n");
    assert_eq!(problem.message, "parameter `target` is declared more than once");
    assert_eq!(
        problem.labels,
        [("target".into(), "declared again here".into()), ("target".into(), "first declared here".into())]
    );
}

#[test]
fn recipe_and_module_share_a_name() {
    let fixture = Fixture::new(&[("jigfile", "mod db\n\ndb:\n    echo hi\n"), ("db.jig", "a:\n")]);
    let problem = fixture.load_err().only();
    assert_eq!(problem.message, "`db` is both a recipe and a module");
    assert_eq!(
        problem.labels,
        [("db".into(), "module defined here".into()), ("db".into(), "recipe defined here".into())]
    );
    assert_eq!(problem.lines, [1, 3]);
}

#[test]
fn alias_collides_with_a_recipe_or_module() {
    let problem = only_error("alias test := build\nbuild:\ntest:\n");
    assert_eq!(problem.message, "`test` is both a recipe and an alias");
    assert_eq!(problem.lines, [1, 3]);

    let fixture = Fixture::new(&[("jigfile", "mod db\nalias db := build\nbuild:\n"), ("db.jig", "a:\n")]);
    assert_eq!(fixture.load_err().only().message, "`db` is both a module and an alias");
}

#[test]
fn the_same_name_in_different_modules_is_fine() {
    let fixture = Fixture::new(&[
        ("jigfile", "mod db\nbuild:\nv := \"1\"\nuse: build\n    echo {{v}}\n"),
        ("db.jig", "build:\nv := \"2\"\nuse:\n    echo {{v}}\n"),
    ]);
    fixture.load();
}

// ---- attributes -----------------------------------------------------------

#[test]
fn unknown_attribute() {
    let problem = only_error("[privat]\nbuild:\n");
    assert_eq!(problem.message, "unknown attribute `privat`");
    assert_eq!(problem.primary(), "privat");
    assert_eq!(problem.help(), "did you mean `private`?");
    assert_eq!(
        problem.notes,
        ["the attributes for a recipe are `group`, `private`, `default`, `confirm`, `example`, `doc` and `no-cd`"]
    );

    assert_eq!(only_error("[no_cd]\nbuild:\n").help(), "did you mean `no-cd`?");
    assert_eq!(only_error("[frobnicate]\nbuild:\n").help, None);
}

#[test]
fn attribute_arguments() {
    let problem = only_error("[group]\nbuild:\n");
    assert_eq!(problem.message, "attribute `group` takes 1 argument, but none were given");
    assert_eq!(problem.primary(), "group");
    assert_eq!(problem.help(), "write `[group(\"name\")]`");

    let problem = only_error("[private(\"yes\")]\nbuild:\n");
    assert_eq!(problem.message, "attribute `private` takes no arguments, but 1 was given");
    assert_eq!(problem.primary(), "private(\"yes\")");

    let problem = only_error("[example]\nbuild:\n");
    assert_eq!(problem.message, "attribute `example` takes 1 to 2 arguments, but none were given");
    assert_eq!(problem.help(), "write `[example(\"command\")]` or `[example(\"command\", \"description\")]`");
    let problem = only_error("[example(\"a\", \"b\", \"c\")]\nbuild:\n");
    assert_eq!(problem.message, "attribute `example` takes 1 to 2 arguments, but 3 were given");
    let problem = only_error("[confirm(\"a\", \"b\")]\nbuild:\n");
    assert_eq!(problem.message, "attribute `confirm` takes 0 to 1 arguments, but 2 were given");
    assert_eq!(problem.help(), "write `[confirm]` or `[confirm(\"message\")]`");
    let problem = only_error("[no-cd(true)]\nbuild:\n");
    assert_eq!(problem.message, "attribute `no-cd` takes no arguments, but 1 was given");

    let problem = only_error("[group(42)]\nbuild:\n");
    assert_eq!(problem.message, "attribute `group` needs a string, got an integer");
    assert_eq!(problem.labels, [("42".into(), "expected a string".into())]);

    let problem = only_error("[doc(`date`)]\nbuild:\n");
    assert_eq!(problem.message, "the argument of `doc` must be a constant string");
    assert_eq!(problem.primary(), "`date`");

    let problem = only_error("[example(\"jig build\", [\"x\"])]\nbuild:\n");
    assert_eq!(problem.message, "attribute `example` needs a string, got a list");

    // A parameter is not available to a load-time attribute...
    let problem = only_error("[group(env)]\nbuild(env):\n");
    assert_eq!(problem.message, "unknown variable `env`");
    // ...but it is to the confirmation message, which is evaluated per run.
    project("[confirm(\"Deploy to \" + env + \"?\")]\nbuild(env):\n").load();
    let problem = only_error("[confirm(\"Deploy to {{evn}}?\")]\nbuild(env):\n");
    assert_eq!(problem.message, "unknown variable `evn`");
    assert_eq!(problem.help(), "did you mean `env`?");
    let problem = only_error("[confirm([\"a\"])]\nbuild:\n");
    assert_eq!(problem.message, "the `confirm` message must be a string, got a list");
}

#[test]
fn constant_attribute_arguments_may_be_expressions() {
    let fixture = project("team := \"core\"\n[group(\"team-\" + team)]\n[doc(uppercase(\"shout\"))]\nbuild:\n");
    let project = fixture.load();
    let recipe = project.schema().recipe(&["build"]).unwrap();
    assert_eq!(recipe.group.as_deref(), Some("team-core"));
    assert_eq!(recipe.doc.as_deref(), Some("SHOUT"));
}

#[test]
fn attribute_on_the_wrong_kind_of_item() {
    let fixture = Fixture::new(&[("jigfile", "[default]\nmod db\n"), ("db.jig", "a:\n")]);
    let problem = fixture.load_err().only();
    assert_eq!(problem.message, "attribute `default` cannot be applied to a module");
    assert_eq!(problem.labels, [("default".into(), "not valid on a module".into())]);
    assert_eq!(problem.help(), "`default` applies to a recipe");

    let fixture = Fixture::new(&[("jigfile", "[confirm]\n[no-cd]\n[example(\"x\")]\nmod db\n"), ("db.jig", "a:\n")]);
    assert_eq!(
        fixture.load_err().errors(),
        [
            "attribute `confirm` cannot be applied to a module",
            "attribute `no-cd` cannot be applied to a module",
            "attribute `example` cannot be applied to a module"
        ]
    );

    let problem = only_error("[group(\"x\")]\nalias b := build\nbuild:\n");
    assert_eq!(problem.message, "attribute `group` cannot be applied to an alias");
    assert_eq!(problem.help(), "`group` applies to a recipe or a module");
    let problem = only_error("[confirm]\nalias b := build\nbuild:\n");
    assert_eq!(problem.message, "attribute `confirm` cannot be applied to an alias");

    // The valid placements load.
    let fixture = Fixture::new(&[
        (
            "jigfile",
            "[group(\"data\")]\n[private]\n[doc(\"Database\")]\nmod db\n\n[private]\nalias b := build\n\n[group(\"g\")]\n[private]\n[default]\n[confirm]\n[example(\"jig build\")]\n[doc(\"d\")]\n[no-cd]\nbuild:\n",
        ),
        ("db.jig", "a:\n"),
    ]);
    fixture.load();
}

#[test]
fn repeated_attribute() {
    let problem = only_error("[group(\"a\")]\n[group(\"b\")]\nbuild:\n");
    assert_eq!(problem.message, "attribute `group` is given more than once");
    assert_eq!(problem.labels, [("group".into(), "repeated here".into()), ("group".into(), "first given here".into())]);
    assert_eq!(problem.lines, [2, 1]);
    // `example` is the one repeatable attribute.
    project("[example(\"a\")]\n[example(\"b\")]\nbuild:\n").load();
}

// ---- settings -------------------------------------------------------------

#[test]
fn unknown_setting() {
    let problem = only_error("set shel := [\"bash\", \"-c\"]\n");
    assert_eq!(problem.message, "unknown setting `shel`");
    assert_eq!(problem.primary(), "shel");
    assert_eq!(problem.help(), "did you mean `shell`?");
    assert_eq!(problem.notes, ["the settings are `shell`, `dotenv` and `export`"]);
    assert_eq!(only_error("set positional-arguments\n").help, None);
}

#[test]
fn setting_value_types() {
    let problem = only_error("set shell := \"bash\"\n");
    assert_eq!(problem.message, "setting `shell` needs a non-empty list of strings, got a string");
    assert_eq!(problem.labels, [("\"bash\"".into(), "expected a non-empty list of strings".into())]);
    assert!(problem.help().contains("set shell := ["));

    assert_eq!(
        only_error("set shell := []\n").message,
        "setting `shell` needs a non-empty list of strings, got a list"
    );
    assert_eq!(
        only_error("set shell := [\"sh\", 1]\n").message,
        "setting `shell` needs a non-empty list of strings, got a list"
    );
    let problem = only_error("set shell\n");
    assert_eq!(problem.message, "setting `shell` needs a non-empty list of strings, got a boolean");
    assert_eq!(problem.primary(), "shell");

    let problem = only_error("set dotenv := 5\n");
    assert_eq!(problem.message, "setting `dotenv` needs `true`, `false` or a path, got an integer");
    assert_eq!(problem.primary(), "5");

    let problem = only_error("set export := \"yes\"\n");
    assert_eq!(problem.message, "setting `export` needs `true` or `false`, got a string");
    assert_eq!(problem.primary(), "\"yes\"");
}

#[test]
fn settings_must_be_constant() {
    let problem = only_error("set shell := [`which bash`, \"-c\"]\n");
    assert_eq!(problem.message, "setting `shell` must be a constant");
    assert_eq!(problem.primary(), "[`which bash`, \"-c\"]");
    let problem = only_error("set dotenv := env(\"DOTENV\", \".env\")\n");
    assert_eq!(problem.message, "setting `dotenv` must be a constant");
    // Constant expressions and constant variables are fine.
    project("sh := \"sh\"\nset shell := [sh, \"-e\" + \"u\", \"-c\"]\nset dotenv := false\nset export := true\n")
        .load();
}

#[test]
fn setting_given_twice() {
    let problem = only_error("set export\nset export := false\n");
    assert_eq!(problem.message, "setting `export` is set more than once");
    assert_eq!(
        problem.labels,
        [("export".into(), "set again here".into()), ("export".into(), "first set here".into())]
    );
    assert_eq!(problem.lines, [2, 1]);
}

// ---- parameters -----------------------------------------------------------

#[test]
fn required_positional_after_optional() {
    let problem = only_error("copy(from = \"a\", to):\n");
    assert_eq!(problem.message, "required parameter `to` follows optional parameter `from`");
    assert_eq!(problem.labels, [("to".into(), "has no default".into()), ("from".into(), "has a default".into())]);
    assert!(problem.help().contains("move `to` before `from`"));
    // Options do not take part in the ordering.
    project("copy(from, --force, to, --mode: string = \"x\", extra = \"\"):\n").load();
}

#[test]
fn list_positional_must_be_last() {
    let problem = only_error("fmt(files: [path], mode):\n");
    assert_eq!(problem.message, "positional `mode` follows the list parameter `files`");
    assert_eq!(problem.label_texts(), ["mode", "files"]);
    assert_eq!(problem.help(), "a list positional must be the last positional");
    assert_eq!(
        only_error("fmt(a: [string] = [], b: [string] = []):\n").message,
        "positional `b` follows the list parameter `a`"
    );
    // Options may follow, and list options are unrestricted.
    project("fmt(mode, files: [path], --tag: [string] = [], --ext: [string] = []):\n").load();
}

#[test]
fn lists_of_bool_and_nested_lists() {
    let problem = only_error("r(--flags: [bool] = []):\n");
    assert_eq!(problem.message, "lists of `bool` are not allowed");
    assert_eq!(problem.primary(), "bool");
    let problem = only_error("r(--matrix: [[string]] = []):\n");
    assert_eq!(problem.message, "nested lists are not allowed");
    assert_eq!(problem.primary(), "[string]");
}

#[test]
fn empty_ranges() {
    let problem = only_error("r(--n: int(5..1)):\n");
    assert_eq!(problem.message, "the range `5..1` is empty");
    assert_eq!(problem.primary(), "int(5..1)");
    let problems = project("r(--x: float(1.0..0.5)):\n").load_err();
    assert_eq!(problems.get("the range `1..0.5` is empty").primary(), "float(1.0..0.5)");
}

#[test]
fn reserved_names() {
    let problem = only_error("r(help):\n");
    assert_eq!(problem.message, "`help` is a reserved parameter name");
    assert_eq!(problem.labels, [("help".into(), "reserved for help".into())]);
    assert_eq!(only_error("r(--help):\n").message, "`help` is a reserved parameter name");
    assert_eq!(only_error("r(--h):\n").message, "`h` is a reserved parameter name");
    assert_eq!(only_error("r(h = \"x\"):\n").message, "`h` is a reserved parameter name");

    let problem = only_error("r(--host -h: string = \"x\"):\n");
    assert_eq!(problem.message, "the short flag `-h` is reserved");
    assert_eq!(problem.primary(), "h");
    // Nothing is wrong with these.
    project("r(helper, --hosts -H: string = \"x\"):\n").load();
}

#[test]
fn duplicate_short_flag() {
    let problem = only_error("r(--tag -t: string = \"\", --target -t: string = \"\"):\n");
    assert_eq!(problem.message, "the short flag `-t` is used by both `--tag` and `--target`");
    assert_eq!(problem.labels, [("t".into(), "used again here".into()), ("t".into(), "first used here".into())]);
}

#[test]
fn environment_name_collisions() {
    let problem = only_error("r(--dry-run, --dry_run):\n");
    assert_eq!(problem.message, "parameters `dry-run` and `dry_run` are both exported as `$dry_run`");
    assert_eq!(
        problem.labels,
        [("dry_run".into(), "also exported as `$dry_run`".into()), ("dry-run".into(), "exported as `$dry_run`".into())]
    );

    for name in ["PATH", "HOME", "PWD", "IFS", "SHELL"] {
        let problem = only_error(&format!("r({name}):\n"));
        assert_eq!(problem.message, format!("parameter `{name}` would replace the environment variable `${name}`"));
        assert_eq!(problem.primary(), name);
        let problem = only_error(&format!("r(--{name}: string = \"\"):\n"));
        assert_eq!(problem.primary(), name);
    }
    // Environment names are case-sensitive: these are different variables.
    project("r(path, --home: string = \"\", --shell: string = \"sh\"):\n").load();
}

#[test]
fn constant_default_of_the_wrong_type() {
    let problem = only_error("r(--jobs: int = \"many\"):\n");
    assert_eq!(problem.message, "invalid default for `--jobs`: expected an integer, got `many`");
    assert_eq!(
        problem.labels,
        [("\"many\"".into(), "not an integer".into()), ("int".into(), "the parameter's type".into())]
    );

    let problem = only_error("r(--jobs: int(1..16) = 32):\n");
    assert_eq!(problem.message, "invalid default for `--jobs`: 32 is not between 1 and 16");
    assert_eq!(problem.label_texts(), ["32", "int(1..16)"]);

    assert_eq!(
        only_error("r(ratio: float(0.0..1.0) = 1.5):\n").message,
        "invalid default for `ratio`: 1.5 is not between 0.0 and 1.0"
    );
    assert_eq!(
        only_error("r(--on: bool = \"yes\"):\n").message,
        "invalid default for `--on`: expected `true` or `false`, got `yes`"
    );
    assert_eq!(
        only_error("r(--tags: [string] = \"one\"):\n").message,
        "invalid default for `--tags`: expected a list, got a string"
    );
    assert_eq!(
        only_error("r(--n: [int] = [1, \"x\"]):\n").message,
        "invalid default for `--n`: expected an integer, got `x`"
    );
    assert_eq!(
        only_error("r(name: string = [\"a\"]):\n").message,
        "invalid default for `name`: expected a string, got a list"
    );
    // The type is found through constant expressions and variables.
    assert_eq!(
        only_error("base := 30\nr(--jobs: int(1..16) = base + 2):\n").message,
        "invalid default for `--jobs`: 32 is not between 1 and 16"
    );

    // An option with no type is a flag.
    let problem = only_error("r(--name = \"x\"):\n");
    assert_eq!(problem.message, "invalid default for `--name`: expected `true` or `false`, got `x`");
    assert_eq!(problem.help(), "an option without a type is a flag; give it one: `--name: string`");
}

#[test]
fn defaults_that_are_fine() {
    project(concat!(
        "base := 2\n",
        "r(\n",
        "    a: int = \"5\",\n", // text that parses as the type
        "    b: float = 2,\n",   // an integer is a number
        "    c: string = 5,\n",  // scalars have a text form
        "    --d: int(1..16) = base + 2,\n",
        "    --e: [int] = [1, 2],\n",
        "    --f: bool = true,\n",
        "    --g: path(file) = \"does/not/exist\",\n", // not checked until it is used
        "    --i: int(1..4) = env(\"JIG_NOT_SET\", 99),\n", // not a constant: checked per run
        "    --j: int(1..2) = num_cpus(),\n",          // depends on the machine: checked per run
        "):\n",
    ))
    .load();
}

#[test]
fn enum_default_outside_the_set() {
    let problem = only_error("deploy(env: \"dev\" | \"staging\" | \"prod\" = \"stagin\"):\n");
    assert_eq!(problem.message, "invalid default for `env`: expected one of dev, staging, prod, got `stagin`");
    assert_eq!(problem.labels[0], ("\"stagin\"".into(), "not one of the allowed values".into()));
    assert_eq!(problem.labels[1].0, "\"dev\" | \"staging\" | \"prod\"");
    assert_eq!(problem.help(), "did you mean `staging`?");

    let problem = only_error("deploy(--envs: [\"dev\" | \"prod\"] = [\"dev\", \"qa\"]):\n");
    assert_eq!(problem.message, "invalid default for `--envs`: expected one of dev, prod, got `qa`");
    assert_eq!(problem.labels[0].1, "not a list of the allowed values");
}

#[test]
fn negation_clashes_with_an_option() {
    let problem = only_error("build(--cache: bool = true, --no-cache):\n");
    assert_eq!(problem.message, "`--no-cache` is both an option and the negation of `--cache`");
    assert_eq!(
        problem.labels,
        [
            ("no-cache".into(), "declared as an option here".into()),
            ("cache".into(), "defaults to true, so it accepts `--no-cache`".into())
        ]
    );
    // A flag that defaults to false has no negation, so there is no clash.
    project("build(--cache, --no-cache):\n").load();
    project("build(--cache: bool = false, --no-cache):\n").load();
    // A default only known at run time may be true.
    let problem = only_error("build(--cache: bool = env(\"CACHE\", \"\") == \"1\", --no-cache):\n");
    assert_eq!(problem.message, "`--no-cache` is both an option and the negation of `--cache`");
}

// ---- dependencies ---------------------------------------------------------

#[test]
fn unknown_dependency() {
    let problem = only_error("build:\ntest: biuld\n");
    assert_eq!(problem.message, "unknown recipe `biuld`");
    assert_eq!(problem.labels, [("biuld".into(), "no such recipe".into())]);
    assert_eq!(problem.help(), "did you mean `build`?");
    assert_eq!(only_error("test: nothing-like-it\n").help, None);
    // Aliases are valid targets and valid suggestions.
    project("alias compile := build\nbuild:\ntest: compile\n").load();
    assert_eq!(only_error("alias compile := build\nbuild:\ntest: compil\n").help(), "did you mean `compile`?");
}

#[test]
fn dependencies_across_modules() {
    let files = |root: &'static str| {
        Fixture::new(&[("jigfile", root), ("db.jig", "migrate:\nmod inner\n"), ("inner.jig", "deep:\n")])
    };
    files("mod db\nup: db::migrate db::inner::deep\n").load();

    let problem = files("mod db\nup: dbb::migrate\n").load_err().only();
    assert_eq!(problem.message, "unknown module `dbb`");
    assert_eq!(problem.primary(), "dbb");
    assert_eq!(problem.help(), "did you mean `db`?");

    let problem = files("mod db\nup: db::migrat\n").load_err().only();
    assert_eq!(problem.message, "unknown recipe `migrat`");
    assert_eq!(problem.primary(), "migrat");
    assert_eq!(problem.help(), "did you mean `migrate`?");

    let problem = files("mod db\nup: db\n").load_err().only();
    assert_eq!(problem.message, "unknown recipe `db`");
    assert_eq!(problem.help(), "`db` is a module; name one of its recipes, like `db::migrate`");

    // Modules do not see their parent's recipes.
    let fixture = Fixture::new(&[("jigfile", "mod db\nbuild:\n"), ("db.jig", "migrate: build\n")]);
    assert_eq!(fixture.load_err().only().message, "unknown recipe `build`");
}

#[test]
fn dependency_with_an_unknown_option() {
    let problem = only_error("build(--release):\ntest: (build --relase)\n");
    assert_eq!(problem.message, "recipe `build` has no option `--relase`");
    assert_eq!(problem.labels, [("relase".into(), "unknown option".into())]);
    assert_eq!(problem.help(), "did you mean `--release`?");
    // A positional cannot be given as an option.
    assert_eq!(
        only_error("build(target):\ntest: (build --target \"x\")\n").message,
        "recipe `build` has no option `--target`"
    );
}

#[test]
fn dependency_with_too_many_positionals() {
    let problem = only_error("build(target):\ntest: (build \"a\" \"b\")\n");
    assert_eq!(problem.message, "too many arguments for `build`");
    assert_eq!(problem.labels, [("\"b\"".into(), "unexpected argument".into())]);
    assert_eq!(problem.notes, ["`build` takes 1 positional argument"]);
    let problem = only_error("build(--release):\ntest: (build \"a\")\n");
    assert_eq!(problem.notes, ["`build` takes no positional arguments"]);
    // A list positional takes any number.
    project("fmt(mode, files: [string]):\ntest: (fmt \"x\" \"a\" \"b\" \"c\")\n").load();
}

#[test]
fn dependency_missing_required_parameters() {
    let problem = only_error("deploy(env, --token: string):\nship: deploy\n");
    assert_eq!(problem.message, "dependency `deploy` is missing required `env` and `--token`");
    assert_eq!(problem.labels, [("deploy".into(), "needs `env` and `--token`".into())]);
    assert_eq!(problem.help(), "pass arguments in parentheses, like `(deploy ...)`");

    let problem = only_error("deploy(env, --token: string):\nship: (deploy \"prod\")\n");
    assert_eq!(problem.message, "dependency `deploy` is missing required `--token`");
    assert_eq!(problem.primary(), "(deploy \"prod\")");
    project("deploy(env, --token: string):\nship: (deploy \"prod\" --token \"t\")\n").load();
}

#[test]
fn dependency_option_values() {
    let problem = only_error("build(--target: string = \"x\"):\ntest: (build --target)\n");
    assert_eq!(problem.message, "option `--target` of `build` needs a value");
    assert_eq!(problem.labels, [("--target".into(), "no value follows".into())]);
    assert_eq!(problem.help(), "write `--target <value>` or `--target=<value>`");
    // The next option is not a value.
    let problem = only_error("build(--target: string = \"x\", --release):\ntest: (build --target --release)\n");
    assert_eq!(problem.message, "option `--target` of `build` needs a value");

    let problem = only_error("build(--target: string = \"x\"):\ntest: (build --target \"a\" --target=\"b\")\n");
    assert_eq!(problem.message, "`--target` of `build` is given more than once");
    assert_eq!(problem.primary(), "\"b\"");

    // Flags take no value, but accept `=expr`; `--no-x` negates a flag.
    project("build(--release, --cache: bool = true):\ntest(--fast): (build --release=fast --no-cache)\n").load();
    let problem = only_error("build(--cache: bool = true):\ntest: (build --no-cache=true)\n");
    assert_eq!(problem.message, "`--no-cache` does not take a value");
    // A flag is not followed by its value: the next word is a positional.
    let problem = only_error("build(--release):\ntest: (build --release true)\n");
    assert_eq!(problem.message, "too many arguments for `build`");
}

#[test]
fn dependency_argument_of_the_wrong_type() {
    let problem = only_error(
        "deploy(env: \"dev\" | \"prod\", --replicas: int(1..16) = 2):\nship: (deploy \"prod\" --replicas 32)\n",
    );
    assert_eq!(problem.message, "invalid value for `--replicas` of `deploy`: 32 is not between 1 and 16");
    assert_eq!(problem.labels, [("32".into(), "out of range".into())]);
    let problem = only_error("deploy(--replicas: int(1..16) = 2):\nship: (deploy --replicas \"many\")\n");
    assert_eq!(problem.labels, [("\"many\"".into(), "not an integer".into())]);

    let problem = only_error("deploy(env: \"dev\" | \"prod\"):\nship: (deploy \"qa\")\n");
    assert_eq!(problem.message, "invalid value for `env` of `deploy`: expected one of dev, prod, got `qa`");
    assert_eq!(problem.primary(), "\"qa\"");

    let problem = only_error("fmt(files: [int]):\nall: (fmt 1 \"two\")\n");
    assert_eq!(problem.message, "invalid value for `files` of `fmt`: expected an integer, got `two`");
    // Values that depend on the run are checked when it happens.
    project("deploy(--replicas: int(1..16) = 2):\nship(n: int): (deploy --replicas n)\n").load();
}

#[test]
fn dependency_arguments_are_checked_as_expressions() {
    let problem = only_error("version := \"1\"\npush(--tag: string):\nship: (push --tag versoin)\n");
    assert_eq!(problem.message, "unknown variable `versoin`");
    assert_eq!(problem.primary(), "versoin");
    assert_eq!(problem.help(), "did you mean `version`?");
    // Parameters of the depending recipe are in scope.
    project("push(--tag: string):\nship(tag): (push --tag tag)\n").load();
}

#[test]
fn dependency_cycles() {
    let problem = only_error("a: b\nb: c\nc: a\n");
    assert_eq!(problem.message, "dependency cycle: `a` -> `b` -> `c` -> `a`");
    assert_eq!(
        problem.labels,
        [
            ("b".into(), "`a` depends on `b`".into()),
            ("c".into(), "`b` depends on `c`".into()),
            ("a".into(), "`c` depends on `a`".into())
        ]
    );
    assert_eq!(problem.lines, [1, 2, 3]);

    let problem = only_error("loop: loop\n");
    assert_eq!(problem.message, "recipe `loop` depends on itself");
    assert_eq!(problem.label_texts(), ["loop"]);

    // Arguments do not break a cycle.
    let problem = only_error("a(--x): (b --y)\nb(--y): (a --x)\n");
    assert_eq!(problem.message, "dependency cycle: `a` -> `b` -> `a`");

    // Through a module, and through an alias.
    let fixture =
        Fixture::new(&[("jigfile", "mod db\nup: db::migrate\n"), ("db.jig", "migrate: seed\nseed: migrate\n")]);
    assert_eq!(fixture.load_err().only().message, "dependency cycle: `db::migrate` -> `db::seed` -> `db::migrate`");
    assert_eq!(only_error("alias again := a\na: again\n").message, "recipe `a` depends on itself");

    // A diamond is not a cycle.
    project("top: left right\nleft: base\nright: base\nbase:\n").load();
}

// ---- aliases and defaults -------------------------------------------------

#[test]
fn alias_to_an_unknown_recipe() {
    let problem = only_error("alias b := biuld\nbuild:\n");
    assert_eq!(problem.message, "alias `b` points to an unknown recipe `biuld`");
    assert_eq!(problem.labels, [("biuld".into(), "no recipe with this name in this module".into())]);
    assert_eq!(problem.help(), "did you mean `build`?");
    // An alias cannot point at another alias.
    assert_eq!(
        only_error("alias a := b\nalias b := build\nbuild:\n").message,
        "alias `a` points to an unknown recipe `b`"
    );
}

#[test]
fn more_than_one_default() {
    let problem = only_error("[default]\na:\n[default]\nb:\n[default]\nc:\n");
    assert_eq!(problem.message, "more than one recipe is marked `[default]`");
    assert_eq!(
        problem.labels,
        [
            ("default".into(), "another default".into()),
            ("default".into(), "another default".into()),
            ("default".into(), "first default".into())
        ]
    );
    assert_eq!(problem.lines, [3, 5, 1]);
    // One per module is fine.
    Fixture::new(&[("jigfile", "mod db\n[default]\na:\n"), ("db.jig", "[default]\nb:\n")]).load();
}

#[test]
fn default_recipe_needs_no_arguments() {
    let problem = only_error("[default]\ndeploy(env, --force):\n");
    assert_eq!(problem.message, "the `[default]` recipe `deploy` must be runnable with no arguments");
    assert_eq!(
        problem.labels,
        [("env".into(), "`env` is required".into()), ("default".into(), "marked as the default here".into())]
    );
    assert_eq!(problem.help(), "give `env` a default value");
    assert_eq!(only_error("[default]\nd(--token: string):\n").labels[0].1, "`--token` is required");
    project("[default]\ndeploy(env = \"dev\", --force, --tags: [string] = []):\n").load();
}

// ---- secrets --------------------------------------------------------------

#[test]
fn secrets_cannot_be_referenced() {
    let cases = [
        // (source, labelled text)
        ("r(--token: secret, --auth: string = \"Bearer \" + token):\n", "token"),
        ("r(--token: secret):\n    curl -H {{token}}\n", "token"),
        ("r(--token: secret):\n    curl -H {{{token}}}\n", "token"),
        ("r(--token: secret):\n    curl -H {{\"Bearer {{token}}\"}}\n", "token"),
        ("r(--token: secret):\n    echo {{uppercase(token)}}\n", "token"),
        ("r(--token: secret):\n    echo {{`echo {{token}}`}}\n", "token"),
        ("push(--auth: string):\nr(--token: secret): (push --auth token)\n", "token"),
        ("[confirm(\"Use {{token}}?\")]\nr(--token: secret):\n", "token"),
        ("r(--tokens: [secret]):\n    echo {{tokens}}\n", "tokens"),
        ("r(token: secret):\n    echo {{if token == \"\" { \"none\" } else { \"some\" }}}\n", "token"),
    ];
    for (source, text) in cases {
        let problem = only_error(source);
        assert_eq!(problem.message, format!("secret parameter `{text}` cannot be used in an expression"), "{source}");
        assert_eq!(problem.labels, [(text.to_string(), "secret used here".to_string())], "{source}");
        assert_eq!(
            problem.help(),
            format!("a secret is only available to the script, as the environment variable `${text}`"),
            "{source}"
        );
    }
    // The environment variable is how a script reads a secret.
    project("r(--token: secret = env(\"TOKEN\", \"\")):\n    curl -H \"Authorization: $token\"\n").load();
}

#[test]
fn secrets_cannot_be_forwarded() {
    let problem = only_error("r(--api-token: secret):\n    deploy {{--api-token}}\n");
    assert_eq!(problem.message, "secret parameter `api-token` cannot be used in an expression");
    assert_eq!(problem.primary(), "api-token");
    assert!(problem.help().ends_with("`$api_token`"));
}

// ---- forwarding -----------------------------------------------------------

#[test]
fn forwarding_something_that_is_not_an_option() {
    let problem = only_error("build(--release):\n    cargo build {{--relese}}\n");
    assert_eq!(problem.message, "`{{--relese}}` does not name an option of `build`");
    assert_eq!(problem.labels, [("relese".into(), "no such option".into())]);
    assert_eq!(problem.help(), "did you mean `release`?");

    let problem = only_error("build(target):\n    cargo build {{--target}}\n");
    assert_eq!(problem.message, "`{{--target}}` forwards an option, but `target` is a positional parameter");
    assert_eq!(problem.labels, [("target".into(), "not an option".into())]);
    assert_eq!(problem.help(), "write `{{target}}` to insert its value");

    // A module variable is not an option either.
    let problem = only_error("mode := \"x\"\nbuild:\n    cargo build {{--mode}}\n");
    assert_eq!(problem.message, "`{{--mode}}` does not name an option of `build`");
}

// ---- expressions ----------------------------------------------------------

#[test]
fn unknown_variables() {
    let problem = only_error("version := \"1\"\nimage := \"demo:\" + versoin\nbuild:\n    echo {{image}}\n");
    assert_eq!(problem.message, "unknown variable `versoin`");
    assert_eq!(problem.labels, [("versoin".into(), "not found".into())]);
    assert_eq!(problem.help(), "did you mean `version`?");
    assert_eq!(problem.lines, [2]);

    // In a body, a default, a string and a backtick.
    assert_eq!(only_error("build(target):\n    echo {{tarrget}}\n").help(), "did you mean `target`?");
    assert_eq!(only_error("build(target, --out: string = taget + \".o\"):\n").help(), "did you mean `target`?");
    assert_eq!(only_error("export v := \"x{{nope}}\"\n").message, "unknown variable `nope`");
    assert_eq!(only_error("export v := `echo {{nope}}`\n").message, "unknown variable `nope`");
    assert_eq!(only_error("build:\n    echo {{{nope}}}\n").message, "unknown variable `nope`");
    assert_eq!(only_error("export v := if nope { 1 } else { 2 }\n").message, "unknown variable `nope`");

    // A function name without parentheses.
    assert_eq!(only_error("export v := os\n").help(), "`os` is a function: call it as `os()`");
    // Modules do not see each other's variables.
    let fixture = Fixture::new(&[
        ("jigfile", "mod db\nexport secret_sauce := \"x\"\n"),
        ("db.jig", "a:\n    echo {{secret_sauce}}\n"),
    ]);
    assert_eq!(fixture.load_err().only().message, "unknown variable `secret_sauce`");
    // Variables do not see parameters.
    assert_eq!(only_error("export v := target\nbuild(target):\n").message, "unknown variable `target`");
}

#[test]
fn unknown_functions_and_arity() {
    let problem = only_error("export v := uppercas(\"x\")\n");
    assert_eq!(problem.message, "unknown function `uppercas`");
    assert_eq!(problem.labels, [("uppercas".into(), "no such function".into())]);
    assert_eq!(problem.help(), "did you mean `uppercase`?");

    let problem = only_error("export v := trim(\"a\", \"b\")\n");
    assert_eq!(problem.message, "`trim` takes 1 argument, but 2 were given");
    assert_eq!(problem.labels, [("trim(\"a\", \"b\")".into(), "wrong number of arguments".into())]);
    assert_eq!(only_error("build:\n    echo {{env()}}\n").message, "`env` takes 1 to 2 arguments, but 0 were given");
    assert_eq!(only_error("build(--n: int = num_cpus(4)):\n").message, "`num_cpus` takes 0 arguments, but 1 was given");
    // Nested inside other expressions, even in a branch that is never taken.
    assert_eq!(only_error("export v := if true { \"a\" } else { nope(1) }\n").message, "unknown function `nope`");
}

#[test]
fn constant_expression_errors_are_found_at_load_time() {
    let problem = only_error("export v := !5\n");
    assert_eq!(problem.message, "`!` needs a boolean, got an integer");
    assert_eq!(problem.primary(), "5");
    assert_eq!(
        only_error("build:\n    echo {{if \"yes\" { 1 } else { 2 }}}\n").message,
        "an `if` condition needs a boolean, got a string"
    );
    assert_eq!(only_error("build:\n    echo {{len(5)}}\n").message, "`len` needs a string or a list, got an integer");
    // Reported once, although `bad` is used twice.
    let problems = project("bad := 1 && true\na:\n    echo {{bad}}\nb:\n    echo {{bad}}\n").load_err();
    assert_eq!(problems.errors(), ["`&&` needs a boolean, got an integer"]);
    // `error(...)` is deliberate and only fires when it is reached in a run.
    project("export v := if os() == \"plan9\" { error(\"unsupported\") } else { \"ok\" }\nw := error(\"never used\")\nbuild(--x: string = error(\"x is required\")):\n    echo {{w}}\n").load();
}

#[test]
fn defaults_see_only_earlier_parameters() {
    let problem = only_error("build(--out: string = target + \".o\", target = \"x\"):\n");
    assert_eq!(problem.message, "parameter `target` is not available here");
    assert_eq!(problem.labels, [("target".into(), "declared later".into())]);
    assert_eq!(problem.help(), "a default may only refer to parameters declared before it");
    // A default that names its own parameter.
    let problem = only_error("build(name: string = name):\n");
    assert_eq!(problem.message, "the default of `name` refers to `name` itself");
    assert_eq!(problem.labels, [("name".into(), "refers to itself".into())]);
    assert_eq!(problem.help(), "a default may only refer to parameters declared before it");
    assert_eq!(only_error("r(a = a):\n").message, "the default of `a` refers to `a` itself");
    // Earlier parameters and module variables are fine; a variable is still
    // visible when a later parameter has the same name.
    project("target := \"module\"\nbuild(first = \"a\", --out: string = first + target, target = \"x\"):\n").load();
}

#[test]
fn choices_cannot_use_parameters() {
    let problem = only_error("deploy(env, --branch: choices(`git branch --list {{env}}`) = \"main\"):\n");
    assert_eq!(problem.message, "`choices(...)` cannot refer to the parameter `env`");
    assert_eq!(problem.labels, [("env".into(), "parameter used here".into())]);
    assert_eq!(
        only_error("r(--x: choices(5) = \"a\"):\n").message,
        "`choices(...)` needs a list or a string of lines, got an integer"
    );
    assert_eq!(only_error("r(--x: choices(nope) = \"a\"):\n").message, "unknown variable `nope`");
    project("envs := [\"dev\", \"prod\"]\nr(--x: choices(envs) = \"dev\", --y: choices(\"a\\nb\") = \"a\", --z: [choices(`ls`)] = []):\n").load();
}

#[test]
fn variable_cycles() {
    let problem = only_error("a := b + \"x\"\nb := \"y\" + c\nc := a\nbuild:\n    echo {{a}}\n");
    assert_eq!(problem.message, "variable `a` depends on itself: `a` -> `b` -> `c` -> `a`");
    assert_eq!(problem.labels, [("a".into(), "this reference closes the cycle".into())]);
    assert_eq!(problem.lines, [3]);

    let problem = only_error("export me := \"x\" + me\n");
    assert_eq!(problem.message, "variable `me` refers to itself");
    assert_eq!(problem.primary(), "me");
    // Also behind something that cannot be evaluated at load time.
    let problem = only_error("export a := `date` + b\nb := a\n");
    assert_eq!(problem.message, "variable `a` depends on itself: `a` -> `b` -> `a`");
}

// ---- labels, wording and order --------------------------------------------

#[test]
fn the_label_names_the_actual_problem() {
    let label = |source: &str| only_error(source).labels[0].clone();
    // The right kind of value, outside the range.
    assert_eq!(label("c(--n: int(1..3) = 7):\n"), ("7".to_string(), "out of range".to_string()));
    assert_eq!(only_error("c(--n: int(1..3) = 7):\n").message, "invalid default for `--n`: 7 is not between 1 and 3");
    assert_eq!(label("c(--n: int(1..) = \"0\"):\n").1, "out of range");
    assert_eq!(label("c(--x: float(0.0..1.0) = 2):\n").1, "out of range");
    assert_eq!(label("c(--n: [int(1..3)] = [1, 7]):\n").1, "an item is out of range");
    // The wrong kind of value.
    assert_eq!(label("c(--n: int(1..3) = \"seven\"):\n").1, "not an integer");
    assert_eq!(label("c(--n: int(1..3) = 1.5):\n").1, "not an integer");
    assert_eq!(label("c(--x: float = \"x\"):\n").1, "not a number");
    assert_eq!(label("c(--n: [int] = [1, \"x\"]):\n").1, "not a list of integers");
    assert_eq!(label("c(--n: [int] = 1):\n").1, "not a list");
    assert_eq!(label("c(--on: bool = 1):\n").1, "not `true` or `false`");
    assert_eq!(label("c(name: string = [\"a\"]):\n").1, "not a string");
    assert_eq!(label("c(e: \"a\" | \"b\" = \"c\"):\n").1, "not one of the allowed values");
}

#[test]
fn value_kinds_are_named_the_same_way_everywhere() {
    assert_eq!(
        only_error("set dotenv := 1.5\n").message,
        "setting `dotenv` needs `true`, `false` or a path, got a number"
    );
    assert_eq!(only_error("[group(1.5)]\nr:\n").message, "attribute `group` needs a string, got a number");
    assert_eq!(only_error("export v := !1.5\n").message, "`!` needs a boolean, got a number");
    assert_eq!(only_error("export v := len(true)\n").message, "`len` needs a string or a list, got a boolean");
    assert_eq!(
        only_error("r(--x: choices(1.5) = \"a\"):\n").message,
        "`choices(...)` needs a list or a string of lines, got a number"
    );
    assert_eq!(
        only_error("r(--on: bool = 1):\n").message,
        "invalid default for `--on`: expected `true` or `false`, got an integer"
    );
    assert_eq!(
        only_error("r(--n: int = 1.5):\n").message,
        "invalid default for `--n`: expected an integer, got a number"
    );
    assert_eq!(
        only_error("r(--n: [int] = 1):\n").message,
        "invalid default for `--n`: expected a list, got an integer"
    );
}

#[test]
fn a_broken_parameter_list_does_not_cascade_into_its_callers() {
    let problems = project("a(x, x):\n    echo {{x}}\nb: (a --bad)\nc: a\nd: (a \"1\" \"2\" \"3\")\n").load_err();
    assert_eq!(problems.errors(), ["parameter `x` is declared more than once"], "\n{}", problems.rendered());
    // The same for other mistakes in the list.
    let problems = project("a(first = \"\", second, --n: int = \"x\"):\nb: a\nc: (a --m 1)\n").load_err();
    assert_eq!(
        problems.errors(),
        [
            "required parameter `second` follows optional parameter `first`",
            "invalid default for `--n`: expected an integer, got `x`"
        ]
    );
    // A sound recipe is still checked, next to a broken one.
    let problems = project("a(x, x):\ngood(--ok):\nb: (a --bad) (good --bad)\n").load_err();
    assert_eq!(problems.errors(), ["parameter `x` is declared more than once", "recipe `good` has no option `--bad`"]);
}

#[test]
fn diagnostics_come_in_source_order() {
    let fixture = Fixture::new(&[
        (
            "jigfile",
            concat!(
                "mod db\n",                 // 1
                "first: nope\n",            // 2: unknown recipe (found late, when dependencies resolve)
                "export v := missing\n",    // 3: unknown variable
                "[privat]\n",               // 4: unknown attribute
                "second(help):\n",          // 5: reserved name
                "    echo {{--nothing}}\n", // 6: forwards no option
                "unused := \"x\"\n",        // 7: warning
                "alias t := tset\n",        // 8: unknown alias target
                "import \"more.jig\"\n",    // 9
                "set shel := [\"sh\"]\n",   // 10: unknown setting
            ),
        ),
        ("db.jig", "migrate: gone\nexport w := also_missing\n"),
        ("more.jig", "third: (second --what)\n"),
    ]);
    let problems = fixture.load_err();
    let places: Vec<(String, usize)> = problems
        .diagnostics
        .iter()
        .map(|d| {
            let span = d.primary_span().unwrap();
            let file = problems.sources.get(span.file);
            (file.path().file_name().unwrap().to_str().unwrap().to_string(), file.line_col(span.start as usize).0)
        })
        .collect();
    let expected: Vec<(String, usize)> = [
        ("jigfile", 2),
        ("jigfile", 3),
        ("jigfile", 4),
        ("jigfile", 5),
        ("jigfile", 6),
        ("jigfile", 7),
        ("jigfile", 8),
        ("jigfile", 10),
        ("db.jig", 1),
        ("db.jig", 2),
    ]
    .iter()
    .map(|(file, line)| (file.to_string(), *line))
    .collect();
    assert_eq!(places, expected, "\n{}", problems.rendered());
    assert_eq!(problems.messages()[0], "unknown recipe `nope`");
    assert_eq!(problems.messages()[5], "variable `unused` is never used");
}

// ---- names that scripts must not have replaced ------------------------------

#[test]
fn names_that_change_how_the_shell_behaves() {
    for name in ["BASH_ENV", "ENV", "PS4", "PROMPT_COMMAND", "SHELLOPTS", "BASHOPTS", "CDPATH", "TMPDIR"] {
        let problem = only_error(&format!("r({name}):\n"));
        assert_eq!(problem.message, format!("parameter `{name}` would replace the environment variable `${name}`"));
        assert_eq!(problem.primary(), name);
    }
    // The dynamic loader's variables, whatever follows the prefix.
    for name in ["LD_PRELOAD", "LD_LIBRARY_PATH", "LD_AUDIT", "DYLD_INSERT_LIBRARIES", "DYLD_LIBRARY_PATH", "LD_"] {
        let problem = only_error(&format!("r(--{name}: string = \"\"):\n"));
        assert_eq!(problem.message, format!("parameter `{name}` would replace the environment variable `${name}`"));
    }
    // A `-` in the name is a `_` in the environment.
    assert_eq!(
        only_error("r(--LD-PRELOAD: string = \"\"):\n").message,
        "parameter `LD-PRELOAD` would replace the environment variable `$LD_PRELOAD`"
    );
    // Names that only resemble them are fine.
    project("r(env, ps4, tmpdir, ld_preload, --LDFLAGS: string = \"\", --MY_LD_PRELOAD: string = \"\", --ENVIRONMENT: string = \"\"):\n").load();
}

#[test]
fn exported_variables_are_held_to_the_same_names() {
    let problem = only_error("export LD_PRELOAD := \"/tmp/evil.so\"\n");
    assert_eq!(problem.message, "variable `LD_PRELOAD` would replace the environment variable `$LD_PRELOAD`");
    assert_eq!(problem.labels, [("LD_PRELOAD".into(), "exported under this name".into())]);
    assert!(problem.help().contains("choose another name"));
    for name in ["PATH", "IFS", "BASH_ENV", "ENV", "PS4", "DYLD_INSERT_LIBRARIES", "TMPDIR"] {
        assert_eq!(
            only_error(&format!("export {name} := \"x\"\n")).message,
            format!("variable `{name}` would replace the environment variable `${name}`")
        );
    }
    // With `set export`, every variable is exported.
    let problems = project("set export\nPATH := \"/bin\"\nfine := \"x\"\nbuild:\n").load_err();
    assert_eq!(problems.errors(), ["variable `PATH` would replace the environment variable `$PATH`"]);
    // A variable that is not exported never reaches a script's environment.
    project("PATH := \"/bin\"\nIFS := \",\"\nbuild:\n    echo {{PATH}} {{IFS}}\n").load();
}

#[test]
fn names_that_zsh_ties_to_its_own_parameters() {
    // In zsh `path` is the array form of `PATH`; an environment variable of
    // that name replaces the search path of the script.
    for name in ["path", "cdpath", "fpath", "manpath", "status", "argv", "pipestatus"] {
        let source = format!("set shell := [\"zsh\", \"-c\"]\np({name}):\n    echo ok\n");
        let problem = only_error(&source);
        assert_eq!(problem.message, format!("parameter `{name}` would replace zsh's special parameter `${name}`"));
        assert_eq!(problem.primary(), name);
        // In other shells these are ordinary names.
        project(&format!("p({name}):\n    echo ok\n")).load();
        project(&format!("set shell := [\"bash\", \"-c\"]\np({name}):\n    echo ok\n")).load();
    }
    // A recipe that zsh runs through its `#!` line, in a module that sh runs.
    let problem = only_error("p(path):\n    #!/usr/bin/env zsh\n    echo ok\nq(path):\n    echo ok\n");
    assert_eq!(problem.message, "parameter `path` would replace zsh's special parameter `$path`");
    assert_eq!(problem.lines, [1]);
    // Exported variables too.
    assert_eq!(
        only_error("set shell := [\"zsh\", \"-c\"]\nexport path := \"x\"\n").message,
        "variable `path` would replace zsh's special parameter `$path`"
    );
    assert_eq!(
        only_error("export status := \"x\"\nr:\n    #!/bin/zsh\n    echo ok\n").message,
        "variable `status` would replace zsh's special parameter `$status`"
    );
    project("export path := \"x\"\nexport status := \"y\"\nr:\n    echo ok\n").load();
}

// ---- large inputs ---------------------------------------------------------

/// Loading is linear in the size of the jigfile: each of these would take
/// minutes if a check compared everything with everything.
#[test]
fn large_jigfiles_load_in_linear_time() {
    let timed = |what: &str, source: String, expect_errors: usize| {
        let fixture = project(&source);
        let started = std::time::Instant::now();
        let errors = match fixture.try_load() {
            Ok(_) => 0,
            Err(error) => error.diagnostics.iter().filter(|d| d.is_error()).count(),
        };
        let elapsed = started.elapsed();
        assert_eq!(errors, expect_errors, "{what}");
        assert!(elapsed < std::time::Duration::from_secs(20), "{what} took {elapsed:?}");
    };

    // An enum with 100,000 values.
    let values: Vec<String> = (0..100_000).map(|i| format!("\"v{i}\"")).collect();
    timed("a large enum", format!("r(x: {} = \"v7\"):\n", values.join(" | ")), 0);

    // 30,000 variables that use one another, and recipes that use them.
    let mut source = String::from("v0 := \"x\"\n");
    for i in 1..30_000 {
        source.push_str(&format!("v{i} := v{} + v0\n", if i % 50 == 0 { 0 } else { i - 1 }));
    }
    for i in 0..5_000 {
        source.push_str(&format!("r{i}:\n    echo {{{{v{}}}}}\n", i * 6 + 5));
    }
    timed("many variables", source, 0);

    // 30,000 recipes, each depending on the one before, with aliases.
    let mut source = String::from("r0:\n");
    for i in 1..30_000 {
        source.push_str(&format!("alias a{i} := r{i}\nr{i}(--flag): (r{} )\n", i - 1).replace("(r0 )", "r0"));
    }
    timed("many recipes", source.replace(" )", ")"), 0);

    // One recipe with 5,000 parameters, each defaulting to the one before.
    let mut source = String::from("r(p0 = \"x\"");
    for i in 1..5_000 {
        source.push_str(&format!(", p{i} = p{}", i - 1));
    }
    source.push_str("):\n");
    timed("many parameters", source, 0);

    // 30,000 separate mistakes.
    let mut source = String::new();
    for i in 0..30_000 {
        source.push_str(&format!("export e{i} := missing{i}\n"));
    }
    timed("many errors", source, 30_000);
}

// ---- many at once ---------------------------------------------------------

#[test]
fn independent_errors_are_all_reported() {
    let fixture = Fixture::new(&[
        (
            "jigfile",
            concat!(
                "set shel := [\"sh\"]\n",
                "mod db\n",
                "v := nope\n",
                "[privat]\n",
                "build(help, --jobs: int = \"x\"):\n",
                "    echo {{--nothing}} {{v}}\n",
                "test: biuld\n",
                "alias t := tset\n",
                "build:\n",
            ),
        ),
        ("db.jig", "migrate(a = \"\", b):\n    echo {{missing}}\n"),
    ]);
    let problems = fixture.load_err();
    let mut messages = problems.errors();
    messages.sort();
    let mut expected = vec![
        "unknown setting `shel`",
        "unknown variable `nope`",
        "unknown attribute `privat`",
        "`help` is a reserved parameter name",
        "invalid default for `--jobs`: expected an integer, got `x`",
        "`{{--nothing}}` does not name an option of `build`",
        "unknown recipe `biuld`",
        "alias `t` points to an unknown recipe `tset`",
        "recipe `build` is defined more than once",
        "required parameter `b` follows optional parameter `a`",
        "unknown variable `missing`",
    ];
    expected.sort();
    assert_eq!(messages, expected, "\n{}", problems.rendered());
}

// ---- warnings -------------------------------------------------------------

#[test]
fn unused_variable_is_a_warning() {
    let fixture = project(
        "unused := \"x\"\nused := \"y\"\nvia := \"z\"\nindirect := via + \"!\"\nbuild:\n    echo {{used}} {{indirect}}\n",
    );
    let project = fixture.load();
    let problems = Problems::of(&project);
    assert_eq!(problems.messages(), ["variable `unused` is never used"]);
    let problem = problems.get("variable `unused` is never used");
    assert_eq!(problem.severity, Severity::Warning);
    assert_eq!(problem.labels, [("unused".into(), "defined here".into())]);
    assert!(problem.help().contains("export"));
}

#[test]
fn variables_count_as_used_wherever_they_appear() {
    let source = concat!(
        "set shell := [sh, \"-c\"]\n",
        "sh := \"sh\"\n",
        "in_default := \"a\"\n",
        "in_dep := \"b\"\n",
        "in_confirm := \"c\"\n",
        "in_choices := [\"d\"]\n",
        "in_attr := \"e\"\n",
        "in_body := \"f\"\n",
        "in_backtick := \"g\"\n",
        "exported_by := `echo {{in_backtick}}`\n",
        "export shown := exported_by\n",
        "dep(x):\n",
        "[confirm(in_confirm)]\n",
        "[group(in_attr)]\n",
        "build(--a: string = in_default, --b: choices(in_choices) = \"d\"): (dep in_dep)\n",
        "    echo {{in_body}}\n",
    );
    assert!(project(source).load().warnings().is_empty());
    // With `set export`, every variable is used: it reaches the scripts.
    assert!(project("set export\nanything := \"x\"\nbuild:\n").load().warnings().is_empty());
    // Variables that only use each other are all unused.
    let project = project("a := b\nb := \"x\"\nbuild:\n").load();
    assert_eq!(project.warnings().len(), 2);
}

#[test]
fn an_unused_variable_from_an_import_is_not_a_warning() {
    // `shared.jig` is imported by two modules; each uses only part of it.
    let fixture = Fixture::new(&[
        ("jigfile", "import \"shared.jig\"\nmod sub\nown := \"x\"\nbuild:\n    echo {{a}}\n"),
        ("sub.jig", "import \"shared.jig\"\ndeploy:\n    echo {{b}}\n"),
        ("shared.jig", "a := \"1\"\nb := \"2\"\n"),
    ]);
    let project = fixture.load();
    assert_eq!(Problems::of(&project).messages(), ["variable `own` is never used"]);
}

#[test]
fn an_unused_parameter_is_not_a_warning() {
    // It is still exported to the script's environment.
    let project = project("build(target, --release, --jobs: int = 4):\n    make\n").load();
    assert!(project.warnings().is_empty());
}

#[test]
fn repeated_enum_value_is_a_warning() {
    let fixture = project("deploy(env: \"dev\" | \"prod\" | \"dev\"):\n");
    let project = fixture.load();
    let problems = Problems::of(&project);
    let problem = problems.get("the value `dev` is listed more than once");
    assert_eq!(problem.severity, Severity::Warning);
    assert_eq!(problem.label_texts(), ["\"dev\"", "\"dev\""]);
    match &project.schema().recipe(&["deploy"]).unwrap().params[0].ty {
        jig_model::Type::Enum { values } => assert_eq!(values, &["dev", "prod"]),
        other => panic!("{other:?}"),
    }
}

#[test]
fn warnings_accompany_errors_in_a_failed_load() {
    let problems = project("unused := \"x\"\nbuild: nope\n").load_err();
    assert_eq!(problems.errors(), ["unknown recipe `nope`"]);
    assert_eq!(problems.get("variable `unused` is never used").severity, Severity::Warning);
}

#[test]
fn the_demo_project_loads_without_warnings() {
    let demo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/demo/jigfile");
    let project =
        jig_engine::Project::load(&demo).unwrap_or_else(|e| panic!("{}", common::render(&e.sources, &e.diagnostics)));
    assert!(project.warnings().is_empty(), "{}", common::render(project.sources(), project.warnings()));
}
