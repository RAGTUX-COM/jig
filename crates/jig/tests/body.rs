//! Body semantics: one script, shells, shebangs, environment and
//! interpolation (DESIGN.md 1.4, 1.7, 1.8).

#[macro_use]
mod common;

use common::Project;

#[test]
fn whole_body_is_one_script() {
    let p = Project::new("r:\n    mkdir -p inner\n    cd inner\n    basename \"$(pwd)\"\n    x=5\n    echo \"x=$x\"\n");
    p.jig().arg("r").run().ok().stdout_is("inner\nx=5\n");
}

#[test]
fn multi_line_if_and_loops() {
    let p = Project::new(
        "r(--loud):\n    if [ \"$loud\" = true ]; then\n        echo LOUD\n    else\n        echo quiet\n    fi\n    for i in 1 2; do\n        echo \"i=$i\"\n    done\n",
    );
    p.jig().arg("r").run().ok().stdout_is("quiet\ni=1\ni=2\n");
    p.jig().args(["r", "--loud"]).run().ok().stdout_is("LOUD\ni=1\ni=2\n");
}

#[test]
fn default_shell_is_sh_eu() {
    // `-e`: the first failing command stops the script.
    let p = Project::new("r:\n    false\n    echo not reached\nu:\n    echo \"$UNDEFINED_VAR_XYZ\"\n");
    p.jig().arg("r").run().code(1).stdout_empty();
    // `-u`: unset variables are errors.
    p.jig().arg("u").run().stdout_empty();
}

#[test]
fn indentation_is_stripped_and_nested_indent_kept() {
    let p = Project::new(
        "r:\n        printf '%s\\n' a\n        if true; then\n            printf '%s\\n' '  kept'\n        fi\n",
    );
    p.jig().arg("r").run().ok().stdout_is("a\n  kept\n");
}

#[test]
fn blank_lines_inside_body_are_kept_and_trailing_dropped() {
    let p = Project::new("r:\n    cat <<'EOF'\n    one\n\n    two\n    EOF\n\n\nother:\n    echo other\n");
    p.jig().arg("r").run().ok().stdout_is("one\n\ntwo\n");
    p.jig().arg("other").run().ok().stdout_is("other\n");
}

#[test]
fn tab_indented_body() {
    let p = Project::new("r:\n\techo tab\n\techo two\n");
    p.jig().arg("r").run().ok().stdout_is("tab\ntwo\n");
}

#[test]
fn recipe_without_body() {
    let p = Project::new("a:\n    echo a\nb: a\n");
    p.jig().arg("b").run().ok().stdout_is("a\n");
}

#[test]
fn set_shell_bash() {
    require!("bash");
    let p = Project::new(
        "set shell := [\"bash\", \"-euo\", \"pipefail\", \"-c\"]\nr:\n    arr=(x y z)\n    echo \"${arr[1]}\"\n    false | true\n    echo after\n",
    );
    // With pipefail, `false | true` fails.
    let out = p.jig().arg("r").run();
    out.code(1).stdout_is("y\n");
}

#[test]
fn set_shell_python() {
    require!("python3");
    let p = Project::new(
        "set shell := [\"python3\", \"-c\"]\nr(name = \"py\"):\n    import os\n    print('hello', os.environ['name'])\n",
    );
    p.jig().args(["r", "there"]).run().ok().stdout_is("hello there\n");
}

#[test]
fn shebang_python() {
    require!("python3");
    let p = Project::new(
        "greet(name: string = \"world\", --shout):\n    #!/usr/bin/env python3\n    import os\n    msg = f\"hello {os.environ['name']}\"\n    print(msg.upper() if os.environ['shout'] == 'true' else msg)\n",
    );
    p.jig().arg("greet").run().ok().stdout_is("hello world\n");
    p.jig().args(["greet", "bob", "--shout"]).run().ok().stdout_is("HELLO BOB\n");
    assert!(p.tmp_entries().is_empty(), "temp files left: {:?}", p.tmp_entries());
}

#[test]
fn shebang_runs_in_module_directory_and_cleans_up() {
    require!("bash");
    let p = Project::new(
        "r:\n    #!/usr/bin/env bash\n    set -eu\n    basename \"$(pwd)\"\n    echo \"$0\" > script-path.txt\n",
    );
    p.mkdir("sub");
    let out = p.jig_in("sub").arg("r").run();
    out.ok();
    let name = p.path().file_name().unwrap().to_string_lossy().into_owned();
    out.stdout_is(&format!("{name}\n"));
    let script = p.read("script-path.txt");
    assert!(!std::path::Path::new(script.trim()).exists(), "shebang temp file {script} was not removed");
}

#[test]
fn shebang_failure_exit_code() {
    require!("bash");
    let p = Project::new("r:\n    #!/usr/bin/env bash\n    exit 5\n");
    p.jig().arg("r").run().code(5);
    assert!(p.tmp_entries().is_empty(), "temp files left: {:?}", p.tmp_entries());
}

#[test]
fn shebang_with_missing_interpreter() {
    let p = Project::new("r:\n    #!/nonexistent/interpreter\n    echo hi\n");
    let out = p.jig().arg("r").run();
    assert_ne!(out.code, Some(0));
    out.stdout_empty().stderr_lacks("panicked");
}

#[test]
fn params_are_exported_to_the_environment() {
    let p = Project::new("r(pos, --dry-run, --n: int = 3, --s: string = \"x y\"):\n    echo \"$pos|$dry_run|$n|$s\"\n");
    p.jig().args(["r", "P", "--dry-run"]).run().ok().stdout_is("P|true|3|x y\n");
}

#[test]
fn exported_variables_and_set_export() {
    let p = Project::new("export EXPORTED := \"e\"\nplain := \"p\"\nr:\n    echo \"${EXPORTED}|${plain:-unset}\"\n");
    p.jig().arg("r").run().ok().stdout_is("e|unset\n");
    let q = Project::new("set export\nv := \"p\"\nr:\n    echo \"$v\"\n");
    q.jig().arg("r").run().ok().stdout_is("p\n");
}

#[test]
fn dotenv_values_are_in_the_environment() {
    let p = Project::new("set dotenv\nr:\n    echo \"$FROM_DOTENV|$QUOTED\"\n");
    p.file(".env", "FROM_DOTENV=dv\nQUOTED=\"a b\"\n# comment\n");
    p.jig().arg("r").run().ok().stdout_is("dv|a b\n");
}

#[test]
fn dotenv_custom_path() {
    let p = Project::new("set dotenv := \"conf/local.env\"\nr:\n    echo \"$LOCAL\"\n");
    p.file("conf/local.env", "LOCAL=yes\n");
    p.jig().arg("r").run().ok().stdout_is("yes\n");
}

#[test]
fn process_environment_wins_over_dotenv() {
    // Unspecified; matches `just` and is the sensible choice.
    let p = Project::new("set dotenv\nr:\n    echo \"$V\"\n");
    p.file(".env", "V=file\n");
    p.jig().arg("r").env("V", "process").run().ok().stdout_is("process\n");
}

#[test]
fn interpolation_is_a_reference_to_an_environment_variable() {
    let p = Project::new(
        "simple := \"abc-1.2\"\nspaced := \"a b\"\nempty := \"\"\nr:\n    printf '[%s]' {{simple}} {{spaced}} {{empty}} {{simple + \"!\"}}\n    echo\n    echo {{simple}}\n",
    );
    // The script never contains a value; the values are listed under it.
    let out = p.jig().args(["-n", "r"]).run();
    out.ok()
        .stderr_has("printf '[%s]' \"${__jig_simple}\" \"${__jig_spaced}\" \"${__jig_empty}\" \"${__jig_1}\"")
        .stderr_has("echo \"${__jig_simple}\"")
        .stderr_has(
            "  with:\n    __jig_simple=abc-1.2\n    __jig_spaced='a b'\n    __jig_empty=''\n    __jig_1='abc-1.2!'\n",
        );
    p.jig().arg("r").run().ok().stdout_is("[abc-1.2][a b][][abc-1.2!]\nabc-1.2\n");
}

#[test]
fn interpolation_is_not_changed_by_the_script_reassigning_a_parameter() {
    let p = Project::new("r(name):\n    name=changed\n    echo \"$name {{name}}\"\n");
    p.jig().args(["r", "given"]).run().ok().stdout_is("changed given\n");
}

#[test]
fn reserved_variable_prefix_is_a_load_error() {
    let p = Project::new("r(__jig_x):\n    echo hi\n");
    p.jig().args(["r", "v"]).run().code(1).stdout_empty().stderr_has("__jig_");
}

#[test]
fn raw_interpolation_is_verbatim() {
    let p = Project::new("cmd := \"echo one; echo two\"\nr:\n    {{{cmd}}}\n");
    p.jig().arg("r").run().ok().stdout_is("one\ntwo\n");
}

#[test]
fn quadruple_brace_is_a_literal() {
    let p = Project::new("r:\n    echo '{{{{not interpolated}}'\n");
    p.jig().arg("r").run().ok().stdout_is("{{not interpolated}}\n");
}

#[test]
fn string_literal_interpolation_is_plain_text() {
    let p = Project::new("who := \"a b\"\nmsg := \"hi {{who}}!\"\nr:\n    printf '[%s]' {{msg}}\n");
    p.jig().arg("r").run().ok().stdout_is("[hi a b!]");
}

#[test]
fn raw_strings_have_no_escapes() {
    let p = Project::new("x := 'a\\nb{{c}}'\nr:\n    printf '%s' {{x}}\n");
    p.jig().arg("r").run().ok().stdout_is("a\\nb{{c}}");
}

#[test]
fn string_escapes() {
    let p = Project::new("x := \"t\\tq\\\"b\\\\ brace\\{\"\nr:\n    printf '%s' {{x}}\n");
    p.jig().arg("r").run().ok().stdout_is("t\tq\"b\\ brace{");
}

#[test]
fn forwarding_every_type() {
    let p = Project::new(
        "r(--flag, --on: bool = true, --s: string = \"x y\", --e: \"a\" | \"b\" = \"a\", --i: int = -3, --f: float = 0.5, --p: path = \"some/path\", --l: [string] = [\"1\", \"2 3\"], --empty: string = \"\"):\n    printf '[%s]' {{--flag}} {{--on}} {{--s}} {{--e}} {{--i}} {{--f}} {{--p}} {{--l}} {{--empty}}\n",
    );
    p.jig()
        .arg("r")
        .run()
        .ok()
        .stdout_is("[--on][--s][x y][--e][a][--i][-3][--f][0.5][--p][some/path][--l][1][--l][2 3]");
    p.jig()
        .args(["r", "--flag", "--l", "z"])
        .run()
        .ok()
        .stdout_is("[--flag][--on][--s][x y][--e][a][--i][-3][--f][0.5][--p][some/path][--l][z]");
}

#[test]
fn forwarding_a_false_negatable_flag() {
    // DESIGN.md 1.7 says a false bool forwards nothing; the engine is moving
    // to `--no-<name>` for negatable flags. Either way `--on` must not appear.
    let p = Project::new("r(--on: bool = true):\n    printf '[%s]' x {{--on}}\n");
    let out = p.jig().args(["r", "--no-on"]).run();
    out.ok();
    let stdout = out.stdout();
    assert!(stdout == "[x]" || stdout == "[x][--no-on]", "got {stdout:?}");
}

#[test]
fn forwarded_values_are_quoted() {
    let p = Project::new("r(--s: string = \"\"):\n    printf '[%s]' {{--s}}\n");
    p.jig()
        .args(["r", "--s", "$(echo pwned); `id` 'q' \"d\""])
        .run()
        .ok()
        .stdout_is("[--s][$(echo pwned); `id` 'q' \"d\"]");
}

#[test]
fn backticks_run_in_module_directory_with_module_shell() {
    let p = Project::new("mod m\nhere := `basename \"$(pwd)\"`\nr:\n    echo {{here}}\n");
    p.file("m/mod.jig", "here := `basename \"$(pwd)\"`\nr:\n    echo {{here}}\n");
    p.mkdir("x");
    p.jig_in("x").args(["m", "r"]).run().ok().stdout_is("m\n");
}

#[test]
fn backtick_strips_one_trailing_newline() {
    let p = Project::new("v := `printf 'a\\n\\n'`\nr:\n    printf '[%s]' \"{{{v}}}\"\n");
    p.jig().arg("r").run().ok().stdout_is("[a\n]");
}

#[test]
fn backtick_interpolation_is_shell_quoted() {
    let p = Project::new("evil := \"x; echo PWNED\"\nv := `printf '%s' {{evil}}`\nr:\n    echo {{v}}\n");
    p.jig().arg("r").run().ok().stdout_is("x; echo PWNED\n");
}

#[test]
fn variables_are_lazy() {
    let p = Project::new("broken := `exit 7`\nfine := \"ok\"\nr:\n    echo {{fine}}\nuse:\n    echo {{broken}}\n");
    p.jig().arg("r").run().ok().stdout_is("ok\n");
    p.jig().arg("use").run().code(1).stderr_has("exit code 7");
}

#[test]
fn variables_are_evaluated_at_most_once() {
    let p = Project::new("v := `echo x >> count.txt; echo v`\na:\n    echo {{v}} {{v}}\nb: a\n    echo {{v}}\n");
    p.jig().arg("b").run().ok().stdout_is("v v\nv\n");
    assert_eq!(p.read("count.txt"), "x\n");
}

#[test]
fn builtin_functions() {
    let p = Project::new(
        "r:\n    echo {{file_name(\"a/b.txt\")}} {{file_stem(\"a/b.txt\")}} {{extension(\"a/b.txt\")}} {{parent_dir(\"a/b/c\")}} {{join(\"a\", \"b\")}} {{\"a\" / \"b\"}}\n    echo {{trim(\"  x \")}} {{uppercase(\"ab\")}} {{lowercase(\"AB\")}} {{replace(\"aXa\", \"X\", \"-\")}} {{quote(\"plain\")}}\n    echo {{len([1, 2, 3])}} {{join_list([\"a\", \"b\"], \"+\")}} {{split(\"a,b\", \",\")}} {{lines(\"x\\ny\")}} {{1 + 2}} {{[1] + [2]}}\n    echo {{if true == !false { \"yes\" } else { \"no\" }}} {{path_exists(\"jigfile\")}} {{path_exists(\"nope\")}} {{\"a\" != \"b\" && true || false}}\n",
    );
    p.jig()
        .arg("r")
        .run()
        .ok()
        .stdout_is("b.txt b txt a/b a/b a/b\nx AB ab a-a 'plain'\n3 a+b a b x y 3 1 2\nyes true false true\n");
}

#[test]
fn error_function_aborts() {
    let p = Project::new("v := error(\"custom failure\")\nr:\n    echo {{v}}\n");
    p.jig().arg("r").run().code(1).stdout_empty().stderr_has("custom failure");
}

#[test]
fn os_and_dirs_functions() {
    let p = Project::new("mod m\n");
    p.file(
        "m/mod.jig",
        "r:\n    echo {{os()}}\n    echo {{jigfile_dir()}}\n    echo {{module_dir()}}\n    echo {{invocation_dir()}}\n",
    );
    p.mkdir("inv");
    let out = p.jig_in("inv").args(["m", "r"]).run();
    out.ok();
    let lines = out.lines();
    assert!(["linux", "macos", "windows"].contains(&lines[0].as_str()));
    let canon = |s: &str| std::fs::canonicalize(s).unwrap();
    assert_eq!(canon(&lines[1]), canon(p.path().to_str().unwrap()));
    assert_eq!(canon(&lines[2]), canon(p.join("m").to_str().unwrap()));
    assert_eq!(canon(&lines[3]), canon(p.join("inv").to_str().unwrap()));
}

#[test]
fn script_stdin_is_inherited() {
    let p = Project::new("r:\n    read line\n    echo \"got $line\"\n");
    p.jig().arg("r").stdin("hello\n").run().ok().stdout_is("got hello\n");
}

#[test]
fn large_script_body() {
    // ~100 KiB of script (just under the usual 128 KiB argv string limit).
    let mut jigfile = String::from("r:\n");
    for i in 0..2000 {
        jigfile.push_str(&format!("    x{i}=\"{}\"\n", "y".repeat(40)));
    }
    jigfile.push_str("    echo done\n");
    let p = Project::new(&jigfile);
    p.jig().arg("r").run().ok().stdout_is("done\n");
}

/// Linux limits one argv string to 128 KiB, so a larger body cannot be passed
/// as `sh -c <script>`. jig says so and points at the fix: a `#!` line makes
/// the script run from a file, where there is no such limit.
#[test]
#[cfg(target_os = "linux")]
fn very_large_script_body() {
    let mut body = String::new();
    for i in 0..4000 {
        body.push_str(&format!("    x{i}=\"{}\"\n", "y".repeat(40)));
    }
    body.push_str("    echo done\n");
    let p = Project::new(&format!("r:\n{body}"));
    p.jig().arg("r").run().code(1).stdout_empty().stderr_has("too large").stderr_has("#!");
    let p = Project::new(&format!("r:\n    #!/bin/sh\n{body}"));
    p.jig().arg("r").run().ok().stdout_is("done\n");
}
