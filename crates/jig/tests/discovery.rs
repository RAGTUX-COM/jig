//! Finding and loading jigfiles and modules (DESIGN.md 1, 1.2, 1.8).

#[macro_use]
mod common;

use common::Project;

#[test]
fn jigfile_found_from_a_subdirectory() {
    let p = Project::new("hello:\n    echo hello from root\n");
    p.mkdir("a/b/c");
    p.jig_in("a/b/c").arg("hello").run().ok().stdout_is("hello from root\n");
}

#[test]
fn capitalised_jigfile_is_found() {
    let p = Project::empty();
    p.file("Jigfile", "hello:\n    echo capital\n");
    p.jig().arg("hello").run().ok().stdout_is("capital\n");
}

#[test]
fn hidden_jigfile_is_found() {
    let p = Project::empty();
    p.file(".jigfile", "hello:\n    echo hidden\n");
    p.mkdir("sub");
    p.jig_in("sub").arg("hello").run().ok().stdout_is("hidden\n");
}

#[test]
fn nearest_jigfile_wins() {
    let p = Project::new("where:\n    echo outer\n");
    p.file("inner/jigfile", "where:\n    echo inner\n");
    p.mkdir("inner/deeper");
    p.jig_in("inner/deeper").arg("where").run().ok().stdout_is("inner\n");
}

#[test]
fn file_option_selects_a_jigfile() {
    let p = Project::empty();
    p.file("other/custom.jig", "hello:\n    echo custom; pwd\n");
    let out = p.jig().args(["-f", "other/custom.jig", "hello"]).run();
    out.ok().stdout_has("custom\n");
    // The recipe runs in the directory of the file that defines it.
    let pwd = out.lines()[1].clone();
    assert!(pwd.ends_with("/other"), "ran in {pwd}");
}

#[test]
fn long_file_option_with_equals() {
    let p = Project::empty();
    p.file("x.jig", "hi:\n    echo x\n");
    p.jig().args(["--file=x.jig", "hi"]).run().ok().stdout_is("x\n");
}

#[test]
fn file_option_missing_file_is_an_error() {
    let p = Project::empty();
    let out = p.jig().args(["-f", "nope.jig", "x"]).run();
    out.code(1).stdout_empty().stderr_has("error:").stderr_has("nope.jig");
}

#[test]
fn file_option_pointing_at_a_directory_is_an_error() {
    let p = Project::empty();
    p.mkdir("dir");
    p.jig().args(["-f", "dir", "x"]).run().code(1).stderr_has("error:").stderr_has("dir");
}

#[test]
fn no_jigfile_is_a_clear_error() {
    let p = Project::empty();
    let out = p.jig().arg("build").run();
    out.code(1).stdout_empty().stderr_has("no jigfile found").stderr_has("--init");
}

#[test]
fn no_jigfile_bare_jig_is_a_clear_error() {
    let p = Project::empty();
    p.jig().run().code(1).stderr_has("no jigfile found");
    p.jig().arg("--list").run().code(1).stderr_has("no jigfile found");
}

#[test]
fn no_jigfile_version_and_help_still_work() {
    let p = Project::empty();
    p.jig().arg("--version").run().ok().stdout_has("jig ");
    p.jig().arg("--help").run().ok().stdout_has("Usage: jig");
}

/// Unspecified: a directory named `jigfile` is skipped during the upward
/// search rather than reported.
#[test]
fn directory_named_jigfile_is_not_loaded() {
    let p = Project::empty();
    p.mkdir("jigfile");
    let out = p.jig().arg("x").run();
    out.code(1).stderr_has("no jigfile found");
}

#[test]
fn module_forms_are_all_found() {
    let p = Project::new("mod flat\nmod nested\nmod third\nmod custom \"lib/thing.jig\"\n\nroot:\n    echo root\n");
    p.file("flat.jig", "w:\n    echo flat\n");
    p.file("nested/mod.jig", "w:\n    echo nested\n");
    p.file("third/jigfile", "w:\n    echo third\n");
    p.file("lib/thing.jig", "w:\n    echo custom\n");
    p.jig().args(["flat", "w"]).run().ok().stdout_is("flat\n");
    p.jig().args(["nested", "w"]).run().ok().stdout_is("nested\n");
    p.jig().args(["third", "w"]).run().ok().stdout_is("third\n");
    p.jig().args(["custom", "w"]).run().ok().stdout_is("custom\n");
}

#[test]
fn recipes_run_in_their_modules_directory() {
    let p = Project::new("mod a\nmod b \"lib/b.jig\"\nroot:\n    pwd\n");
    p.file("a/mod.jig", "w:\n    pwd\n");
    p.file("lib/b.jig", "w:\n    pwd\n");
    p.mkdir("elsewhere/deep");
    let root = std::fs::canonicalize(p.path()).unwrap();
    let pwd = |args: &[&str]| {
        let out = p.jig_in("elsewhere/deep").args(args).run();
        out.ok();
        std::fs::canonicalize(out.stdout().trim()).unwrap()
    };
    assert_eq!(pwd(&["root"]), root);
    assert_eq!(pwd(&["a", "w"]), root.join("a"));
    assert_eq!(pwd(&["b", "w"]), root.join("lib"));
}

#[test]
fn no_cd_runs_in_the_invocation_directory() {
    let p = Project::new("mod m\n[no-cd]\nhere:\n    pwd\n");
    p.file("m/mod.jig", "[no-cd]\nhere:\n    pwd\n");
    p.mkdir("sub/x");
    let expected = std::fs::canonicalize(p.join("sub/x")).unwrap();
    for args in [vec!["here"], vec!["m", "here"]] {
        let out = p.jig_in("sub/x").args(&args).run();
        out.ok();
        assert_eq!(std::fs::canonicalize(out.stdout().trim()).unwrap(), expected, "{args:?}");
    }
}

#[test]
fn nested_modules_resolve_relative_to_their_parent() {
    let p = Project::new("mod outer\n");
    p.file("outer/mod.jig", "mod inner\n");
    p.file("outer/inner.jig", "mod innermost\n");
    p.file("outer/innermost/mod.jig", "deep:\n    echo deep; basename \"$(pwd)\"\n");
    p.jig().args(["outer", "inner", "innermost", "deep"]).run().ok().stdout_is("deep\ninnermost\n");
}

#[test]
fn deep_module_nesting() {
    // Twenty levels of `<name>/mod.jig`.
    let p = Project::new("mod m0\n");
    let mut dir = String::new();
    for i in 0..20 {
        dir.push_str(&format!("m{i}/"));
        let body = if i == 19 { "leaf:\n    echo leaf\n".to_string() } else { format!("mod m{}\n", i + 1) };
        p.file(&format!("{dir}mod.jig"), &body);
    }
    let mut args: Vec<String> = (0..20).map(|i| format!("m{i}")).collect();
    args.push("leaf".into());
    p.jig().args(&args).run().ok().stdout_is("leaf\n");
    p.jig().arg("--list").run().ok().stdout_has("leaf");
}

#[test]
fn import_adds_items_to_the_importing_module() {
    let p = Project::new("import \"common.jig\"\n\nmain: helper\n    echo main {{shared}}\n");
    p.file("common.jig", "shared := \"from-import\"\n\n# A helper\nhelper:\n    echo helper\n");
    p.jig().arg("main").run().ok().stdout_is("helper\nmain from-import\n");
    p.jig().arg("--list").run().ok().stdout_has("helper").stdout_has("A helper");
}

#[test]
fn modules_do_not_see_each_others_variables() {
    let p = Project::new("secret_var := \"root\"\nmod m\n");
    p.file("m.jig", "show:\n    echo {{secret_var}}\n");
    let out = p.jig().args(["m", "show"]).run();
    out.code(1).stderr_has("unknown variable `secret_var`");
}

#[test]
fn settings_apply_only_to_their_module() {
    require!("bash");
    let p = Project::new("set shell := [\"bash\", \"-c\"]\nmod m\nshell:\n    echo ${BASH_VERSION:+bash}\n");
    p.file("m.jig", "shell:\n    echo \"[${BASH_VERSION:-}]\"\n");
    p.jig().arg("shell").run().ok().stdout_is("bash\n");
    // Without its own `set shell`, the module uses the default `sh -eu -c`.
    // (On systems where `sh` is bash, BASH_VERSION is still set; only check
    // that the module ran.)
    p.jig().args(["m", "shell"]).run().ok();
}

#[test]
fn bare_module_with_default_runs_it() {
    let p = Project::new("mod m\n");
    p.file("m.jig", "[default]\nhi:\n    echo default of m\nother:\n    echo other\n");
    p.jig().arg("m").run().ok().stdout_is("default of m\n");
}

#[test]
fn bare_module_without_default_prints_its_overview() {
    let p = Project::new("mod m\n");
    p.file("m.jig", "# Say hi\nhi:\n    echo hi\n");
    let out = p.jig().arg("m").run();
    out.ok().stdout_has("Usage: jig m").stdout_has("hi").stdout_has("Say hi");
}
