//! Quoting and injection: argument values must reach the script as exactly
//! one intact word and never execute (DESIGN.md 1.7).

#[macro_use]
mod common;

use common::Project;

/// Hostile values. Each must arrive intact and must not create `PWNED*`.
const NASTY: &[&str] = &[
    "two words",
    "  leading and trailing  ",
    "single ' quote",
    "double \" quote",
    "both ' and \" quotes",
    "'",
    "''",
    "\"",
    "$(touch PWNED1)",
    "`touch PWNED2`",
    "; touch PWNED3",
    "&& touch PWNED4",
    "| touch PWNED5",
    "a\ntouch PWNED6",
    "line1\nline2\n",
    "*",
    "?",
    "[a-z]*",
    "~",
    "~root",
    "$HOME",
    "${HOME}",
    "$1",
    "\\",
    "\\n",
    "-n",
    "--help",
    "-e",
    "#comment",
    "a#b",
    "{{x}}",
    "{a,b}",
    "!",
    "!!",
    ">out.txt",
    "<in",
    "2>&1",
    "héllo ✓ 日本 🎉",
    "\t",
    " ",
    "=",
    "a=b",
    "%s%n",
    "'\\''",
    "'$(touch PWNED7)'",
    "\"$(touch PWNED8)\"",
];

/// Runs `jig <args>` and checks that stdout lists `expected` one item per
/// NUL-terminated record and that no `PWNED*` file appeared.
fn check(p: &Project, args: &[&str], expected: &[&str]) {
    let out = p.jig().args(args).run();
    out.ok();
    let got: Vec<String> =
        out.stdout_bytes.split(|b| *b == 0).map(|s| String::from_utf8_lossy(s).into_owned()).collect();
    // The output ends with a NUL, so the last split is empty.
    let mut want: Vec<String> = expected.iter().map(|s| s.to_string()).collect();
    want.push(String::new());
    assert_eq!(got, want, "args {args:?}");
    let pwned: Vec<_> = std::fs::read_dir(p.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("PWNED") || n == "out.txt")
        .collect();
    assert!(pwned.is_empty(), "an argument executed: {pwned:?} (args {args:?})");
}

#[test]
fn positional_interpolation_is_one_intact_word() {
    let p = Project::new("r(v):\n    printf '%s\\0' {{v}}\n");
    for value in NASTY {
        check(&p, &["r", "--", value], &[value]);
    }
}

#[test]
fn positional_environment_variable_is_intact() {
    let p = Project::new("r(v):\n    printf '%s\\0' \"$v\"\n");
    for value in NASTY {
        check(&p, &["r", "--", value], &[value]);
    }
}

#[test]
fn option_value_is_one_intact_word() {
    let p = Project::new("r(--v: string = \"\"):\n    printf '%s\\0' {{v}}\n");
    for value in NASTY {
        let arg = format!("--v={value}");
        check(&p, &["r", &arg], &[value]);
    }
}

#[test]
fn forwarded_option_is_intact() {
    let p = Project::new("r(--v: string = \"\"):\n    printf '%s\\0' {{--v}}\n");
    for value in NASTY {
        let arg = format!("--v={value}");
        check(&p, &["r", &arg], &["--v", value]);
    }
}

#[test]
fn empty_string_becomes_an_empty_word() {
    let p = Project::new("r(v):\n    printf '%s\\0' {{v}}\n");
    check(&p, &["r", ""], &[""]);
}

#[test]
fn list_items_are_each_one_word() {
    let p = Project::new("r(vs: [string]):\n    printf '%s\\0' {{vs}}\n");
    let mut args = vec!["r", "--"];
    args.extend(NASTY.iter().copied());
    check(&p, &args, NASTY);
}

#[test]
fn list_option_items_are_each_one_word() {
    let p = Project::new("r(--t: [string] = []):\n    printf '%s\\0' {{--t}}\n");
    let mut args = vec!["r".to_string()];
    let mut expected = Vec::new();
    for value in NASTY {
        args.push(format!("--t={value}"));
        expected.push("--t");
        expected.push(*value);
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    check(&p, &args, &expected);
}

#[test]
fn dependency_arguments_are_one_word() {
    for value in NASTY {
        let escaped = value.replace('\\', "\\\\").replace('"', "\\\"").replace('{', "\\{").replace('\n', "\\n");
        let jigfile = format!(
            "v := \"{escaped}\"\nleaf(x, --t: [string] = []):\n    printf '%s\\0' {{{{x}}}} \"$x\" {{{{t}}}}\ntop: (leaf v --t v)\n"
        );
        let p = Project::new(&jigfile);
        check(&p, &["top"], &[value, value, value]);
    }
}

#[test]
fn values_passed_from_cli_through_dependency_arguments() {
    let p = Project::new("leaf(x):\n    printf '%s\\0' {{x}}\ntop(v): (leaf v)\n");
    for value in NASTY {
        check(&p, &["top", "--", value], &[value]);
    }
}

#[test]
fn raw_interpolation_of_a_user_value_is_verbatim() {
    // `{{{...}}}` is explicitly unquoted: the author opted in.
    let p = Project::new("r(v):\n    printf '%s\\0' {{{v}}}\n");
    check(&p, &["r", "a b"], &["a", "b"]);
}

#[test]
fn quote_function_always_quotes() {
    // `quote` yields shell source; insert it verbatim with `{{{...}}}`.
    let p = Project::new("r(v):\n    printf '%s\\0' {{{quote(v)}}}\n");
    for value in NASTY {
        check(&p, &["r", "--", value], &[value]);
    }
}

#[test]
fn values_in_shebang_scripts_are_intact_via_environment() {
    require!("python3");
    let p = Project::new(
        "r(v):\n    #!/usr/bin/env python3\n    import os, sys\n    sys.stdout.write(os.environ['v'] + '\\0')\n",
    );
    for value in NASTY {
        check(&p, &["r", "--", value], &[value]);
    }
}

#[test]
fn dry_run_shows_references_and_lists_the_values() {
    let p = Project::new("r(v):\n    printf '%s\\0' {{v}}\n");
    let out = p.jig().args(["-n", "r", "it's $(x)"]).run();
    out.ok().stdout_empty().stderr_has("printf '%s\\0' \"${__jig_v}\"").stderr_has("__jig_v='it'\\''s $(x)'");
}

#[test]
fn parameter_names_do_not_leak_between_recipes() {
    let p = Project::new("a(x):\n    printf '%s\\0' \"${y-unset}\"\nb(y): (a y)\n");
    check(&p, &["b", "v"], &["unset"]);
}

// --- `{{x}}` in places other than a bare word --------------------------------

#[test]
fn value_inside_double_quotes_is_intact() {
    let p = Project::new("r(v):\n    printf '%s\\0' \"{{v}}\" \"<{{v}}>\"\n");
    for v in NASTY {
        check(&p, &["r", "--", v], &[v, &format!("<{v}>")]);
    }
}

#[test]
fn value_inside_single_quotes_is_intact() {
    let p = Project::new("r(v):\n    printf '%s\\0' '{{v}}' '<{{v}}>'\n");
    for v in NASTY {
        check(&p, &["r", "--", v], &[v, &format!("<{v}>")]);
    }
}

#[test]
fn value_inside_command_substitution_is_intact() {
    let p = Project::new("r(v):\n    printf '%s\\0' \"$(printf '%s.' {{v}})\"\n");
    for v in NASTY {
        check(&p, &["r", "--", v], &[&format!("{v}.")]);
    }
}

#[test]
fn value_inside_a_comment_never_runs() {
    let p = Project::new("r(v):\n    # called with {{v}}\n    printf '%s\\0' done\n");
    for v in NASTY {
        check(&p, &["r", "--", v], &["done"]);
    }
}

#[test]
fn value_inside_a_here_document_is_intact() {
    // The delimiter line inside a value must not end the document.
    let p = Project::new("r(v):\n    cat <<END\n    <{{v}}>\n    END\n    printf '\\0'\n");
    for v in NASTY.iter().chain(&["END", "a\nEND\ntouch PWNED9"]) {
        check(&p, &["r", "--", v], &[&format!("<{v}>\n")]);
    }
}

#[test]
fn value_inside_a_quoted_here_document_is_a_load_error() {
    let p = Project::new("r(v):\n    cat <<'END'\n    {{v}}\n    END\n");
    let out = p.jig().args(["r", "x"]).run();
    out.code(1).stdout_empty().stderr_has("here-document").stderr_has("jigfile:3:5");
}

#[test]
fn value_inside_arithmetic_is_a_load_error() {
    // A shell evaluates a variable's contents there, however it is written.
    let p = Project::new("r(v):\n    echo $(( {{v}} + 1 ))\n");
    p.jig().args(["r", "1"]).run().code(1).stdout_empty().stderr_has("{{v}}").stderr_has("jigfile:2:");
}

#[test]
fn interpolation_in_a_non_posix_shell_is_a_load_error() {
    let p = Project::new("set shell := [\"fish\", \"-c\"]\nr(v):\n    echo {{v}}\n");
    p.jig().args(["r", "x"]).run().code(1).stdout_empty().stderr_has("cannot be used in a script for `fish`");

    let p = Project::new("r(v):\n    #!/usr/bin/env python3\n    print(\"{{v}}\")\n");
    p.jig().args(["r", "x"]).run().code(1).stdout_empty().stderr_has("cannot be used in a script for `python3`");
}

#[test]
fn other_interpreters_read_values_from_the_environment() {
    require!("python3");
    let p = Project::new(
        "r(v):\n    #!/usr/bin/env python3\n    import os, sys\n    sys.stdout.write(os.environ[\"v\"] + \"\\0\")\n",
    );
    for v in NASTY {
        check(&p, &["r", "--", v], &[v]);
    }
}

#[test]
fn forwarding_inside_quotes_is_a_load_error() {
    let p = Project::new("r(--level: int = 1):\n    echo \"{{--level}}\"\n");
    p.jig().arg("r").run().code(1).stdout_empty().stderr_has("{{--level}}");
}

#[test]
fn demo_migration_name_is_inert() {
    // The demo interpolates inside double quotes; run it on a copy.
    let p = Project::empty();
    for name in ["jigfile", "db.jig", "containers.jig"] {
        p.file(name, &std::fs::read_to_string(common::demo_dir().join(name)).unwrap());
    }
    let out = p.jig().args(["-q", "db", "migrate", "$(touch PWNED)"]).run();
    out.ok().stdout_has("$(touch PWNED)");
    assert!(!p.exists("PWNED"));
}

// --- integers in places a shell evaluates -------------------------------------

#[test]
fn an_int_parameter_is_accepted_in_arithmetic() {
    require!("bash");
    let p2 = Project::new(
        "set shell := [\"bash\", \"-eu\", \"-c\"]\nr(n: int, --by: int = 2):\n    echo $(( {{n}} * {{by}} ))\n    [[ {{n}} -lt 10 ]] && echo small || echo big\n",
    );
    p2.jig().args(["r", "--", "-3"]).run().ok().stdout_is("-6\nsmall\n");
    p2.jig().args(["r", "--by", "5", "40"]).run().ok().stdout_is("200\nbig\n");
    // The digits are never part of the script.
    p2.jig().args(["-n", "r", "41"]).run().ok().stderr_lacks("41 *").stderr_has("__jig_n=41");
    // A script may not assign to jig's variable.
    let p = Project::new("r(n: int):\n    echo $(( {{n}} += 1 ))\n");
    p.jig().args(["r", "1"]).run().code(1).stdout_empty();
}

#[test]
fn only_integers_are_accepted_in_arithmetic() {
    for decl in ["v", "v: float", "v: \"1\" | \"2\"", "v: string = \"1\""] {
        let p = Project::new(&format!("r({decl}):\n    echo $(( {{{{v}}}} + 1 ))\n"));
        p.jig().args(["r", "1"]).run().code(1).stdout_empty().stderr_has("`int`");
    }
    // A hostile value never gets as far as a script: `int` rejects it.
    let p = Project::new("r(v: int):\n    echo $(( {{v}} + 1 ))\n");
    p.jig().args(["r", "a[$(touch PWNED)]"]).run().code(2).stdout_empty();
    assert!(!p.exists("PWNED"));
}
