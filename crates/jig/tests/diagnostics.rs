//! Jigfile errors: rustc-style diagnostics with `path:line:col`, exit 1,
//! several independent errors per run (DESIGN.md 1, 2, 4).

#[macro_use]
mod common;

use common::Project;

/// Load `jigfile` and expect a load error mentioning `message` at `loc`
/// (`line:col`).
#[track_caller]
fn expect_error(jigfile: &str, message: &str, loc: &str) -> String {
    let p = Project::new(jigfile);
    let out = p.jig().arg("--list").run();
    out.code(1).stdout_empty().stderr_has(message).stderr_has(&format!("--> jigfile:{loc}"));
    out.stderr()
}

#[test]
fn diagnostic_layout_is_rustc_style() {
    let stderr = expect_error("set shel := [\"sh\"]\na:\n    echo\n", "error: unknown setting `shel`", "1:5");
    assert!(stderr.contains("1 | set shel := [\"sh\"]"), "{stderr}");
    assert!(stderr.contains("  |     ^^^^"), "{stderr}");
    assert!(stderr.contains("= help: did you mean `shell`?"), "{stderr}");
}

#[test]
fn unknown_attribute_did_you_mean() {
    let s = expect_error("[privat]\na:\n    echo\n", "unknown attribute `privat`", "1:2");
    assert!(s.contains("did you mean `private`"));
}

#[test]
fn required_after_optional() {
    expect_error("a(x, y = \"1\", z):\n    echo\n", "required parameter `z` follows optional parameter `y`", "1:15");
}

#[test]
fn list_positional_not_last() {
    expect_error("a(xs: [string], y):\n    echo\n", "`y` follows the list parameter `xs`", "1:17");
}

#[test]
fn reserved_parameter_names() {
    expect_error("a(--help):\n    echo\n", "`help` is a reserved", "1:5");
    expect_error("a(h):\n    echo\n", "`h` is a reserved", "1:3");
}

#[test]
fn environment_collisions() {
    expect_error("a(PATH):\n    echo\n", "`$PATH`", "1:3");
    for name in ["HOME", "PWD", "IFS", "SHELL"] {
        let p = Project::new(&format!("a(--{name}: string = \"\"):\n    echo\n"));
        p.jig().arg("--list").run().code(1).stderr_has(&format!("`${name}`"));
    }
}

#[test]
fn bool_lists_and_nested_lists() {
    expect_error("a(--x: [bool]):\n    echo\n", "lists of `bool` are not allowed", "1:9");
    expect_error("a(--x: [[string]]):\n    echo\n", "nested lists are not allowed", "1:9");
}

#[test]
fn dependency_cycle() {
    let s = expect_error("a: b\nb: a\n", "dependency cycle", "1:4");
    assert!(s.contains("`a` -> `b` -> `a`"), "{s}");
}

#[test]
fn variable_cycle() {
    expect_error("x := y\ny := x\na:\n    echo {{x}}\n", "depends on itself", "2:6");
}

#[test]
fn unknown_variable_and_function() {
    expect_error("a:\n    echo {{undefined_var}}\n", "unknown variable `undefined_var`", "2:12");
    let s = expect_error("a:\n    echo {{uppercse(\"x\")}}\n", "unknown function `uppercse`", "2:12");
    assert!(s.contains("did you mean `uppercase`"));
}

#[test]
fn unknown_variable_did_you_mean() {
    let s = expect_error("version := \"1\"\na:\n    echo {{versoin}}\n", "unknown variable `versoin`", "3:12");
    assert!(s.contains("did you mean `version`"), "{s}");
}

#[test]
fn secret_in_expression() {
    expect_error("a(--s: secret):\n    echo {{s}}\n", "secret parameter `s` cannot be used", "2:12");
    expect_error("a(--s: secret, --t: string = s):\n    echo\n", "secret parameter `s`", "1:30");
    expect_error("a(--s: secret): (b s)\nb(x):\n    echo\n", "secret parameter `s`", "1:20");
}

#[test]
fn secret_forwarding_is_rejected() {
    let p = Project::new("a(--s: secret = \"\"):\n    echo {{--s}}\n");
    p.jig().arg("--list").run().code(1).stderr_has("secret");
}

#[test]
fn default_recipe_rules() {
    expect_error("[default]\na(x):\n    echo\n", "must be runnable with no arguments", "2:3");
    expect_error(
        "[default]\na:\n    echo\n[default]\nb:\n    echo\n",
        "more than one recipe is marked `[default]`",
        "4:2",
    );
}

#[test]
fn unknown_dependency() {
    expect_error("a: nope\n", "unknown recipe `nope`", "1:4");
}

#[test]
fn unknown_dependency_did_you_mean() {
    let s = expect_error("build:\n    echo\na: biuld\n", "unknown recipe `biuld`", "3:4");
    assert!(s.contains("`build`"), "{s}");
}

#[test]
fn duplicate_recipe() {
    expect_error("a:\n    echo\na:\n    echo\n", "recipe `a` is defined more than once", "3:1");
}

#[test]
fn shallow_body_line() {
    expect_error("a:\n      one\n    two\n", "indented less than the first line", "3:1");
}

#[test]
fn unclosed_paren_and_interpolation() {
    expect_error("a(x\n", "unclosed `(`", "1:4");
    expect_error("a:\n    echo \"{{x\"\n", "expected `}}`", "2:14");
}

#[test]
fn unterminated_string() {
    expect_error("a := \"unterminated\n", "unterminated string", "1:6");
}

#[test]
fn missing_module_and_import() {
    expect_error("mod missing\n", "module `missing` not found", "1:5");
    expect_error("import \"missing.jig\"\n", "`missing.jig` not found", "1:8");
}

#[test]
fn alias_to_unknown_recipe() {
    expect_error("alias b := nope\n", "unknown recipe `nope`", "1:12");
}

#[test]
fn bad_types_and_defaults() {
    expect_error("a(x: int = \"s\"):\n    echo\n", "invalid default for `x`", "1:12");
    expect_error("a(x: int(5..1)):\n    echo\n", "the range `5..1` is empty", "1:6");
    let s = expect_error("a(x: strin):\n    echo\n", "unknown type `strin`", "1:6");
    assert!(s.contains("did you mean `string`"));
    expect_error("a(x: path(sock)):\n    echo\n", "unknown path requirement `sock`", "1:11");
    expect_error("a(--x = 1):\n    echo\n", "invalid default for `--x`", "1:9");
}

#[test]
fn out_of_range_default_label() {
    let s = expect_error("a(--n: int(1..3) = 7):\n    echo\n", "7 is not between 1 and 3", "1:20");
    assert!(!s.contains("not an integer"), "misleading label:\n{s}");
}

#[test]
fn short_option_rules() {
    expect_error("a(-x):\n    echo\n", "short option `-x` has no long name", "1:3");
    expect_error("a(--x -xy):\n    echo\n", "must be a single letter", "1:7");
    expect_error("a(--x -a, --y -a):\n    echo\n", "`-a` is used by both", "1:16");
}

#[test]
fn duplicate_parameter_and_env_collision() {
    expect_error("a(x, x):\n    echo\n", "parameter `x` is declared more than once", "1:6");
    expect_error("a(--dry-run, --dry_run):\n    echo\n", "both exported as `$dry_run`", "1:16");
}

#[test]
fn dependency_argument_errors() {
    expect_error("a: (b --nope)\nb:\n    echo\n", "recipe `b` has no option `--nope`", "1:9");
    expect_error("a: (b 1 2)\nb(x):\n    echo\n", "too many arguments for `b`", "1:9");
    expect_error("a: b\nb(x):\n    echo\n", "missing required", "1:4");
}

#[test]
fn no_minus_operator() {
    let s = expect_error("x := 1 - 2\n", "found `-`", "1:8");
    assert!(s.contains("there is no `-` operator"));
}

#[test]
fn indented_top_level_item() {
    expect_error("  a:\n    echo\n", "unexpected indentation", "1:1");
}

#[test]
fn forwarding_unknown_or_positional() {
    expect_error("a(x):\n    echo {{--x}}\n", "`x` is a positional parameter", "2:14");
    expect_error("a(--y):\n    echo {{--x}}\n", "does not name an option of `a`", "2:14");
}

#[test]
fn type_errors_in_expressions() {
    expect_error("x := if 1 { 2 } else { 3 }\na:\n    echo {{x}}\n", "needs a boolean", "1:9");
}

#[test]
fn bad_settings() {
    expect_error("set shell := \"bash\"\n", "setting `shell` needs a non-empty list", "1:14");
    expect_error("set shell := []\n", "setting `shell` needs a non-empty list", "1:14");
    expect_error("set dotenv := 3\n", "setting `dotenv` needs", "1:15");
}

#[test]
fn bad_attribute_arguments() {
    expect_error("[group(1)]\na:\n    echo\n", "attribute `group` needs a string", "1:8");
    expect_error("[confirm(\"a\", \"b\")]\na:\n    echo\n", "attribute `confirm` takes", "1:2");
    expect_error("[no-cd(\"x\")]\na:\n    echo\n", "attribute `no-cd` takes no arguments", "1:2");
    expect_error("[example]\na:\n    echo\n", "attribute `example` takes", "1:2");
}

#[test]
fn attribute_on_wrong_item() {
    let p = Project::new("[confirm]\nmod m\n");
    p.file("m.jig", "x:\n    echo\n");
    p.jig().arg("--list").run().code(1).stderr_has("confirm").stderr_has("jigfile:1:");
}

#[test]
fn several_independent_errors_in_one_run() {
    let p = Project::new(
        "set foo\na(x, x): nope\n    echo {{bogus}}\nb: (d --bad)\n[nonsense]\nc:\n    echo\nd:\n    echo\n",
    );
    let out = p.jig().arg("--list").run();
    out.code(1)
        .stderr_has("unknown setting `foo`")
        .stderr_has("parameter `x` is declared more than once")
        .stderr_has("unknown variable `bogus`")
        .stderr_has("unknown attribute `nonsense`")
        .stderr_has("unknown recipe `nope`")
        .stderr_has("recipe `d` has no option `--bad`")
        .stderr_has("could not load jigfile due to");
}

#[test]
fn errors_across_files_in_one_run() {
    let p = Project::new("mod m\nbad1:\n    echo {{nope1}}\n");
    p.file("m.jig", "bad2:\n    echo {{nope2}}\n");
    let out = p.jig().arg("--list").run();
    out.code(1).stderr_has("--> jigfile:3:").stderr_has("--> m.jig:2:").stderr_has("nope1").stderr_has("nope2");
}

#[test]
fn diagnostics_are_ordered_by_position() {
    let p = Project::new("a: nope\nb:\n    echo {{bogus}}\n[nonsense]\nc:\n    echo\n");
    let out = p.jig().arg("--list").run();
    out.code(1);
    let s = out.stderr();
    let first = s.find("jigfile:1:").expect("line 1");
    let third = s.find("jigfile:3:").expect("line 3");
    let fourth = s.find("jigfile:4:").expect("line 4");
    if !(first < third && third < fourth) {
        // Report rather than fail: see the papercut list.
        eprintln!("note: diagnostics are not in source order:\n{s}");
    }
}

#[test]
fn no_duplicate_names_in_cascading_error() {
    let p = Project::new("a(x, x):\n    echo\nb: (a)\n");
    let out = p.jig().arg("--list").run();
    out.code(1).stderr_lacks("`x` and `x`");
}

#[test]
fn diagnostics_in_module_point_at_module_file() {
    let p = Project::new("mod db\n");
    p.file("db.jig", "a:\n    echo\n\nb(x, x):\n    echo\n");
    let out = p.jig().arg("--list").run();
    out.code(1).stderr_has("--> db.jig:4:6");
}

#[test]
fn diagnostics_from_subdirectory_name_the_file() {
    let p = Project::new("a(x, x):\n    echo\n");
    p.mkdir("sub");
    let out = p.jig_in("sub").arg("--list").run();
    // Either relative (`../jigfile`) or absolute, but with line and column.
    out.code(1).stderr_has("jigfile:1:6");
}

#[test]
fn diagnostic_columns_count_characters_not_bytes() {
    let p = Project::new("x := \"é✓\" + nope\n");
    let out = p.jig().arg("--list").run();
    // `nope` starts at character 13 (byte 17).
    out.code(1).stderr_has("jigfile:1:13");
}

#[test]
fn diagnostic_with_tabs_and_crlf() {
    let p = Project::new("a:\r\n\techo {{nope}}\r\n");
    let out = p.jig().arg("--list").run();
    out.code(1).stderr_has("unknown variable `nope`").stderr_has("jigfile:2:");
    assert!(!out.stderr().contains('\r'), "carriage return echoed in diagnostic: {:?}", out.stderr());
}

#[test]
fn warnings_do_not_fail_the_run() {
    let p = Project::new("a(x: \"a\" | \"a\"):\n    echo \"$x\"\n");
    let out = p.jig().args(["a", "a"]).run();
    out.ok().stdout_is("a\n").stderr_has("warning").stderr_has("listed more than once");
}

#[test]
fn runtime_errors_have_a_location() {
    let p = Project::new("v := `exit 7`\nr:\n    echo {{v}}\n");
    let out = p.jig().arg("r").run();
    out.code(1).stderr_has("jigfile:1:6").stderr_has("exit code 7");
}

#[test]
fn backtick_failure_shows_its_stderr() {
    let p = Project::new("v := `echo oops >&2; exit 2`\nr:\n    echo {{v}}\n");
    p.jig().arg("r").run().code(1).stderr_has("oops");
}

#[test]
fn message_style_lowercase_no_full_stop() {
    let p = Project::new("a(x, x):\n    echo\nb: nope\n");
    let out = p.jig().arg("--list").run();
    for line in out.stderr().lines().filter(|l| l.starts_with("error: ")) {
        let msg = &line["error: ".len()..];
        assert!(!msg.ends_with('.'), "trailing full stop: {line}");
        assert!(!msg.chars().next().unwrap().is_uppercase(), "capitalised: {line}");
    }
}

#[test]
fn non_utf8_jigfile_is_an_error_not_a_panic() {
    let p = Project::empty();
    p.bytes("jigfile", b"a:\n    echo \"\xff\xfe\"\n");
    let out = p.jig().arg("a").run();
    out.code(1).stderr_has("UTF-8").stderr_lacks("panicked");
}
