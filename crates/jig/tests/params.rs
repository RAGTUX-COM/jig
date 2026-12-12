//! Every parameter kind and type from the command line (DESIGN.md 1.3, 1.5,
//! 1.8, 2).

#[macro_use]
mod common;

use common::Project;

/// A recipe that prints each named environment variable on its own line as
/// `name=[value]`.
fn printer(signature: &str, names: &[&str]) -> String {
    let mut body = String::new();
    for name in names {
        let var = name.replace('-', "_");
        body.push_str(&format!("    printf '%s=[%s]\\n' {name} \"${var}\"\n"));
    }
    format!("r{signature}:\n{body}")
}

#[test]
fn positionals_bind_in_order() {
    let p = Project::new(&printer("(a, b, c)", &["a", "b", "c"]));
    p.jig().args(["r", "1", "2", "3"]).run().ok().stdout_is("a=[1]\nb=[2]\nc=[3]\n");
}

#[test]
fn missing_required_positional_is_a_usage_error() {
    let p = Project::new(&printer("(a, b)", &["a", "b"]));
    let out = p.jig().args(["r", "1"]).run();
    out.code(2).stdout_empty().stderr_has("<B>");
}

#[test]
fn too_many_positionals_is_a_usage_error() {
    let p = Project::new(&printer("(a)", &["a"]));
    p.jig().args(["r", "1", "2"]).run().code(2).stdout_empty().stderr_has("2");
}

#[test]
fn optional_positionals_take_defaults() {
    let p = Project::new(&printer("(a, b = \"dflt\")", &["a", "b"]));
    p.jig().args(["r", "x"]).run().ok().stdout_is("a=[x]\nb=[dflt]\n");
    p.jig().args(["r", "x", "y"]).run().ok().stdout_is("a=[x]\nb=[y]\n");
}

#[test]
fn options_long_short_and_equals() {
    let p = Project::new(&printer("(--name -n: string = \"d\")", &["name"]));
    p.jig().args(["r"]).run().ok().stdout_is("name=[d]\n");
    p.jig().args(["r", "--name", "v1"]).run().ok().stdout_is("name=[v1]\n");
    p.jig().args(["r", "--name=v2"]).run().ok().stdout_is("name=[v2]\n");
    p.jig().args(["r", "-n", "v3"]).run().ok().stdout_is("name=[v3]\n");
    p.jig().args(["r", "-n=v4"]).run().ok().stdout_is("name=[v4]\n");
}

#[test]
fn option_value_with_equals_sign_inside() {
    let p = Project::new(&printer("(--kv: string)", &["kv"]));
    p.jig().args(["r", "--kv=a=b=c"]).run().ok().stdout_is("kv=[a=b=c]\n");
    p.jig().args(["r", "--kv", "a=b"]).run().ok().stdout_is("kv=[a=b]\n");
}

#[test]
fn required_option_missing_is_a_usage_error() {
    let p = Project::new(&printer("(--must: string)", &["must"]));
    p.jig().args(["r"]).run().code(2).stdout_empty().stderr_has("--must");
}

#[test]
fn option_missing_its_value_is_a_usage_error() {
    let p = Project::new(&printer("(--name: string = \"d\")", &["name"]));
    p.jig().args(["r", "--name"]).run().code(2).stderr_has("--name");
}

#[test]
fn options_and_positionals_interleave() {
    let p = Project::new(&printer("(a, b, --o: string = \"\", --f)", &["a", "b", "o", "f"]));
    p.jig().args(["r", "--o", "O", "A", "--f", "B"]).run().ok().stdout_is("a=[A]\nb=[B]\no=[O]\nf=[true]\n");
}

#[test]
fn flags_default_false_and_set_true() {
    let p = Project::new(&printer("(--flag -f)", &["flag"]));
    p.jig().args(["r"]).run().ok().stdout_is("flag=[false]\n");
    p.jig().args(["r", "--flag"]).run().ok().stdout_is("flag=[true]\n");
    p.jig().args(["r", "-f"]).run().ok().stdout_is("flag=[true]\n");
}

#[test]
fn flag_explicit_true_and_false() {
    let p = Project::new(&printer("(--flag)", &["flag"]));
    p.jig().args(["r", "--flag=true"]).run().ok().stdout_is("flag=[true]\n");
    p.jig().args(["r", "--flag=false"]).run().ok().stdout_is("flag=[false]\n");
    p.jig().args(["r", "--flag=maybe"]).run().code(2).stderr_has("maybe");
}

#[test]
fn negatable_flag() {
    let p = Project::new(&printer("(--color: bool = true)", &["color"]));
    p.jig().args(["r"]).run().ok().stdout_is("color=[true]\n");
    p.jig().args(["r", "--no-color"]).run().ok().stdout_is("color=[false]\n");
    p.jig().args(["r", "--color=false"]).run().ok().stdout_is("color=[false]\n");
    p.jig().args(["r", "--no-color", "--color"]).run().ok().stdout_is("color=[true]\n");
}

#[test]
fn no_prefix_rejected_for_flags_defaulting_to_false() {
    let p = Project::new(&printer("(--flag)", &["flag"]));
    p.jig().args(["r", "--no-flag"]).run().code(2).stderr_has("--no-flag");
}

#[test]
fn short_flags_combine() {
    let p = Project::new(&printer("(--a -a, --b -b, --c -c: string = \"\")", &["a", "b", "c"]));
    let out = p.jig().args(["r", "-ab"]).run();
    // Unspecified by DESIGN.md; clap-style clustering is the sensible
    // behaviour, an error would be acceptable too, but not a silent misparse.
    if out.code == Some(0) {
        out.stdout_is("a=[true]\nb=[true]\nc=[]\n");
    } else {
        out.code(2);
    }
}

#[test]
fn repeatable_list_option() {
    let p = Project::new("r(--tag -t: [string] = []):\n    printf '[%s]\\n' {{tag}}\n    echo \"count=$#\"\n");
    p.jig().args(["r", "-t", "a", "--tag", "b c", "-t=d"]).run().ok().stdout_is("[a]\n[b c]\n[d]\ncount=0\n");
}

#[test]
fn empty_list_option_inserts_nothing() {
    let p = Project::new("r(--tag: [string] = []):\n    printf '[%s]' x {{tag}}\n    echo\n");
    p.jig().args(["r"]).run().ok().stdout_is("[x]\n");
}

#[test]
fn variadic_positional() {
    let p = Project::new("r(first, rest: [string]):\n    printf '[%s]' \"$first\" {{rest}}\n    echo\n");
    p.jig().args(["r", "1", "2", "3 4"]).run().ok().stdout_is("[1][2][3 4]\n");
    // A list with no default needs at least one value.
    p.jig().args(["r", "1"]).run().code(2).stdout_empty();
}

#[test]
fn variadic_positional_with_default() {
    let p = Project::new("r(rest: [string] = [\"a\", \"b\"]):\n    printf '[%s]' {{rest}}\n    echo\n");
    p.jig().args(["r"]).run().ok().stdout_is("[a][b]\n");
    p.jig().args(["r", "z"]).run().ok().stdout_is("[z]\n");
}

#[test]
fn list_option_requires_a_value_when_no_default() {
    let p = Project::new("r(--t: [string]):\n    echo {{t}}\n");
    p.jig().args(["r"]).run().code(2).stdout_empty().stderr_has("--t");
    p.jig().args(["r", "--t", "x"]).run().ok().stdout_is("x\n");
}

#[test]
fn list_environment_variable_joins_items() {
    // DESIGN.md does not say how a list is exported; newline-separated items
    // is the current behaviour.
    let p = Project::new("r(--t: [string] = []):\n    printf '<%s>' \"$t\"\n");
    p.jig().args(["r", "--t", "a", "--t", "b"]).run().ok().stdout_is("<a\nb>");
}

#[test]
fn enum_values() {
    let p = Project::new(&printer("(env: \"dev\" | \"staging\" | \"prod\")", &["env"]));
    p.jig().args(["r", "prod"]).run().ok().stdout_is("env=[prod]\n");
    let out = p.jig().args(["r", "prd"]).run();
    out.code(2).stdout_empty().stderr_has("did you mean `prod`").stderr_has("dev, staging, prod");
}

#[test]
fn enum_option_did_you_mean() {
    let p = Project::new(&printer("(--env -e: \"dev\" | \"staging\" = \"dev\")", &["env"]));
    p.jig().args(["r", "-e", "stagin"]).run().code(2).stderr_has("did you mean `staging`");
}

#[test]
fn int_and_ranges() {
    let p = Project::new(&printer("(--n: int(1..16) = 2, --m: int(..0) = 0, --k: int(5..) = 5, --i: int = 0)", &["n"]));
    p.jig().args(["r", "--n", "16"]).run().ok().stdout_is("n=[16]\n");
    p.jig().args(["r", "--n", "1"]).run().ok();
    p.jig().args(["r", "--n", "17"]).run().code(2).stderr_has("17");
    p.jig().args(["r", "--n", "0"]).run().code(2);
    p.jig().args(["r", "--n", "x"]).run().code(2).stderr_has("x");
    p.jig().args(["r", "--n", "1.5"]).run().code(2);
    p.jig().args(["r", "--m", "-5"]).run().ok();
    p.jig().args(["r", "--m", "1"]).run().code(2);
    p.jig().args(["r", "--k", "4"]).run().code(2);
    p.jig().args(["r", "--i", "-9223372036854775808"]).run().ok();
    p.jig().args(["r", "--i", "99999999999999999999"]).run().code(2);
}

#[test]
fn negative_number_as_positional() {
    let p = Project::new(&printer("(n: int)", &["n"]));
    let out = p.jig().args(["r", "-3"]).run();
    // `-3` looks like a short option; `--` must always work.
    if out.code != Some(0) {
        out.code(2);
    }
    p.jig().args(["r", "--", "-3"]).run().ok().stdout_is("n=[-3]\n");
}

#[test]
fn float_and_ranges() {
    let p = Project::new(&printer("(--r: float(0.0..1.0) = 0.5)", &["r"]));
    p.jig().args(["r", "--r", "0.25"]).run().ok().stdout_is("r=[0.25]\n");
    p.jig().args(["r", "--r", "1"]).run().ok();
    p.jig().args(["r", "--r", "1.5"]).run().code(2);
    p.jig().args(["r", "--r", "-0.1"]).run().code(2);
    for bad in ["nan", "inf", "-inf", "abc", ""] {
        p.jig().args(["r", "--r", bad]).run().code(2);
    }
}

#[test]
fn bool_positional() {
    let p = Project::new(&printer("(b: bool)", &["b"]));
    p.jig().args(["r", "true"]).run().ok().stdout_is("b=[true]\n");
    p.jig().args(["r", "false"]).run().ok().stdout_is("b=[false]\n");
    p.jig().args(["r", "yes"]).run().code(2);
}

#[test]
fn secret_is_exported_but_never_shown() {
    let p = Project::new("r(--token: secret = env(\"MY_TOKEN\", \"\")):\n    echo \"len=${#token}\"\n");
    p.jig().args(["r", "--token", "hunter2"]).run().ok().stdout_is("len=7\n");
    let out = p.jig().env("MY_TOKEN", "abcd").args(["-x", "r"]).run();
    out.ok().stdout_is("len=4\n").stderr_lacks("abcd");
    let dump = p.jig().env("MY_TOKEN", "abcd").arg("--dump").run();
    dump.ok().stdout_lacks("abcd");
    let help = p.jig().env("MY_TOKEN", "abcd").args(["r", "--help"]).run();
    help.ok().stdout_lacks("abcd").stdout_has("MY_TOKEN");
}

#[test]
fn choices_from_backtick() {
    let p = Project::new(&printer("(--branch: choices(`printf 'main\\ndevelop\\n'`) = \"main\")", &["branch"]));
    p.jig().args(["r", "--branch", "develop"]).run().ok().stdout_is("branch=[develop]\n");
    let out = p.jig().args(["r", "--branch", "feature"]).run();
    out.stdout_empty().stderr_has("feature");
    assert_ne!(out.code, Some(0));
}

#[test]
fn choices_invalid_value_is_a_usage_error() {
    let p = Project::new(&printer("(--branch: choices(`printf 'main\\ndevelop\\n'`) = \"main\")", &["branch"]));
    p.jig().args(["r", "--branch", "developp"]).run().code(2).stderr_has("did you mean `develop`");
}

#[test]
fn choices_from_list_variable() {
    let p =
        Project::new(&format!("regions := [\"eu\", \"us\"]\n{}", printer("(region: choices(regions))", &["region"])));
    p.jig().args(["r", "us"]).run().ok().stdout_is("region=[us]\n");
    assert_ne!(p.jig().args(["r", "ap"]).run().code, Some(0));
}

#[test]
fn path_file_and_dir_validation() {
    let p = Project::new(
        "f(p: path(file)):\n    echo \"$p\"\nd(p: path(dir)):\n    echo \"$p\"\ne(p: path(exists)):\n    echo \"$p\"\n",
    );
    p.file("a.txt", "x");
    p.mkdir("adir");
    p.jig().args(["f", "a.txt"]).run().ok().stdout_is("a.txt\n");
    p.jig().args(["d", "adir"]).run().ok().stdout_is("adir\n");
    p.jig().args(["e", "adir"]).run().ok();
    p.jig().args(["e", "a.txt"]).run().ok();
    let out = p.jig().args(["f", "adir"]).run();
    out.stdout_empty().stderr_has("is not a file");
    assert_ne!(out.code, Some(0));
    let out = p.jig().args(["d", "a.txt"]).run();
    out.stdout_empty().stderr_has("is not a directory");
    let out = p.jig().args(["e", "missing"]).run();
    out.stdout_empty().stderr_has("does not exist");
    assert_ne!(out.code, Some(0));
}

#[test]
fn empty_path_does_not_exist() {
    let p = Project::new(
        "f(p: path(file)):\n    echo \"[$p]\"\nd(p: path(dir)):\n    echo \"[$p]\"\ne(p: path(exists)):\n    echo \"[$p]\"\n",
    );
    for recipe in ["f", "d", "e"] {
        let out = p.jig().args([recipe, ""]).run();
        out.stdout_empty();
        assert_ne!(out.code, Some(0), "`jig {recipe} ''` should fail");
    }
}

#[test]
fn bad_path_is_a_usage_error() {
    let p = Project::new("f(p: path(file)):\n    echo \"$p\"\n");
    p.jig().args(["f", "missing"]).run().code(2);
}

#[test]
fn relative_paths_from_a_subdirectory_resolve_against_the_invocation_directory() {
    let p = Project::new(
        "plain(p: path):\n    cat \"$p\"\nfile(p: path(file)):\n    cat \"$p\"\nlist(ps: [path]):\n    cat {{ps}}\nopt(--p: path = \"none\"):\n    cat {{--p}} 2>/dev/null || cat \"$p\"\n",
    );
    p.file("sub/data.txt", "sub-data\n");
    p.file("data.txt", "root-data\n");
    for recipe in ["plain", "file", "list"] {
        p.jig_in("sub").args([recipe, "data.txt"]).run().ok().stdout_is("sub-data\n");
    }
    p.jig_in("sub").args(["opt", "--p", "data.txt"]).run().ok().stdout_is("sub-data\n");
    p.jig_in("sub").args(["list", "data.txt", "../data.txt"]).run().ok().stdout_is("sub-data\nroot-data\n");
    // From the module directory itself the path is unchanged.
    p.jig().args(["plain", "data.txt"]).run().ok().stdout_is("root-data\n");
}

#[test]
fn absolute_paths_are_left_alone() {
    let p = Project::new("plain(p: path):\n    echo \"$p\"\n");
    p.mkdir("sub");
    p.jig_in("sub").args(["plain", "/etc"]).run().ok().stdout_is("/etc\n");
}

/// Unspecified: a path *default* written in the jigfile is relative to the
/// module (where the recipe runs), not to the invocation directory.
#[test]
fn path_defaults_are_relative_to_the_module() {
    let p = Project::new("r(p: path(file) = \"data.txt\"):\n    cat \"$p\"\n");
    p.file("data.txt", "root-data\n");
    p.mkdir("sub");
    p.jig_in("sub").arg("r").run().ok().stdout_is("root-data\n");
}

#[test]
fn defaults_reference_earlier_params_variables_backticks_and_env() {
    let p = Project::new(
        "base := \"B\"\nr(a: string = \"A\", b: string = a + \"-\" + base, c: string = `echo bt`, d: string = env(\"JIG_E2E_X\", \"unset\"), --e: string = b + \"!\"):\n    echo \"$a $b $c $d $e\"\n",
    );
    p.jig().arg("r").run().ok().stdout_is("A A-B bt unset A-B!\n");
    p.jig().args(["r", "z"]).env("JIG_E2E_X", "set").run().ok().stdout_is("z z-B bt set z-B!\n");
    p.jig().args(["r", "z", "y", "--e", "E"]).run().ok().stdout_is("z y bt unset E\n");
}

#[test]
fn defaults_are_evaluated_only_when_needed() {
    let p = Project::new("r(a: string = `exit 9`):\n    echo \"$a\"\n");
    p.jig().args(["r", "given"]).run().ok().stdout_is("given\n");
    let out = p.jig().arg("r").run();
    out.code(1).stderr_has("exit code 9");
}

#[test]
fn env_default_without_fallback_errors_when_unset() {
    let p = Project::new("r(--t: string = env(\"JIG_E2E_UNSET_VAR\")):\n    echo \"$t\"\n");
    p.jig().args(["r", "--t", "x"]).run().ok().stdout_is("x\n");
    p.jig().arg("r").run().code(1).stderr_has("JIG_E2E_UNSET_VAR");
    p.jig().arg("r").env("JIG_E2E_UNSET_VAR", "v").run().ok().stdout_is("v\n");
}

#[test]
fn kebab_case_params_export_with_underscores() {
    let p =
        Project::new("r(--dry-run, --max-count: int = 3, my-arg = \"x\"):\n    echo \"$dry_run $max_count $my_arg\"\n");
    p.jig().args(["r", "--dry-run", "--max-count", "4"]).run().ok().stdout_is("true 4 x\n");
}

#[test]
fn unknown_option_suggests_a_similar_one() {
    let p = Project::new("r(--replicas: int = 1):\n    echo\n");
    let out = p.jig().args(["r", "--replcas", "3"]).run();
    out.code(2).stdout_empty().stderr_has("--replcas").stderr_has("`--replicas`");
}

#[test]
fn double_dash_ends_option_parsing() {
    let p = Project::new("r(args: [string] = []):\n    printf '[%s]' {{args}}\n    echo\n");
    p.jig().args(["r", "--", "--x", "-y", "--"]).run().ok().stdout_is("[--x][-y][--]\n");
}

#[test]
fn value_starting_with_dash_attached_with_equals() {
    let p = Project::new("r(--o: string = \"\"):\n    printf '[%s]\\n' \"$o\"\n");
    p.jig().args(["r", "--o=-x"]).run().ok().stdout_is("[-x]\n");
    p.jig().args(["r", "--o=--y"]).run().ok().stdout_is("[--y]\n");
}

#[test]
fn values_are_not_validated_when_option_is_repeated_scalar() {
    // Unspecified: repeating a scalar option keeps the last value.
    let p = Project::new("r(--o: string = \"\"):\n    echo \"$o\"\n");
    p.jig().args(["r", "--o", "a", "--o", "b"]).run().ok().stdout_is("b\n");
}

#[test]
fn unicode_arguments() {
    let p = Project::new("r(a):\n    printf '[%s]' \"$a\" {{a}}\n");
    p.jig().args(["r", "héllo wörld ✓ 日本"]).run().ok().stdout_is("[héllo wörld ✓ 日本][héllo wörld ✓ 日本]");
}

#[cfg(unix)]
#[test]
fn non_utf8_argument_is_rejected_cleanly() {
    use std::os::unix::ffi::OsStringExt;
    let p = Project::new("r(a):\n    echo \"$a\"\n");
    let out = p.jig().arg("r").arg(std::ffi::OsString::from_vec(vec![b'a', 0xff, b'b'])).run();
    // Either rejected as a usage error or passed through; never a panic.
    assert!(out.code == Some(2) || out.code == Some(0) || out.code == Some(1), "{:?}", out.code);
    out.stderr_lacks("panicked");
}
