//! Attributes, doc comments and aliases (DESIGN.md 1.2, 1.3, 2).

#[macro_use]
mod common;

use common::Project;

#[test]
fn bare_jig_runs_the_default_recipe() {
    let p = Project::new("other:\n    echo other\n[default]\nmain:\n    echo main\n");
    p.jig().run().ok().stdout_is("main\n");
}

#[test]
fn bare_jig_without_default_prints_the_overview() {
    let p = Project::new("# Does a thing\nthing:\n    echo thing\n");
    let out = p.jig().run();
    out.ok().stdout_has("thing").stdout_has("Does a thing").stdout_has("Usage:");
    assert!(!out.stdout().contains("\nthing\n"), "should not run `thing`");
}

#[test]
fn private_recipes_are_hidden_but_runnable() {
    let p = Project::new(
        "[private]\nhidden:\n    echo hidden ran\n_underscore:\n    echo underscore\nvisible:\n    echo v\n",
    );
    p.jig().arg("--list").run().ok().stdout_lacks("hidden").stdout_has("visible");
    p.jig().arg("--help").run().ok().stdout_lacks("hidden");
    p.jig().arg("hidden").run().ok().stdout_is("hidden ran\n");
    let dump = p.jig().arg("--dump").run();
    dump.ok().stdout_has("\"private\": true");
}

#[test]
fn private_module_is_hidden_but_usable() {
    let p = Project::new("[private]\nmod internal\npublic:\n    echo p\n");
    p.file("internal.jig", "task:\n    echo internal task\n");
    p.jig().arg("--list").run().ok().stdout_lacks("internal");
    p.jig().arg("--help").run().ok().stdout_lacks("internal");
    p.jig().args(["internal", "task"]).run().ok().stdout_is("internal task\n");
}

#[test]
fn private_alias_is_hidden() {
    let p = Project::new("[private]\nalias secretname := build\nbuild:\n    echo build\n");
    p.jig().arg("--list").run().ok().stdout_lacks("secretname");
    p.jig().arg("secretname").run().ok().stdout_is("build\n");
}

#[test]
fn groups_become_headings() {
    let p = Project::new(
        "[group(\"build\")]\ncompile:\n    echo\n[group(\"deploy\")]\nship:\n    echo\nloose:\n    echo\n[group(\"deploy\")]\nmod infra\n",
    );
    p.file("infra.jig", "up:\n    echo\n");
    let out = p.jig().arg("--help").run();
    out.ok();
    let text = out.stdout();
    let build = text.find("Build:").expect("Build heading");
    let deploy = text.find("Deploy:").expect("Deploy heading");
    let compile = text.find("compile").unwrap();
    let ship = text.find("ship").unwrap();
    let infra = text.find("infra").unwrap();
    assert!(build < compile && compile < deploy && deploy < ship && deploy < infra, "{text}");
    p.jig().arg("--list").run().ok().stdout_has("Build:").stdout_has("Deploy:");
}

#[test]
fn confirm_with_yes_runs() {
    let p = Project::new("[confirm(\"Really?\")]\nr:\n    echo ran\n");
    p.jig().args(["--yes", "r"]).run().ok().stdout_is("ran\n");
    p.jig().args(["-y", "r"]).run().ok().stdout_is("ran\n");
}

#[test]
fn confirm_without_terminal_is_declined() {
    let p = Project::new("before:\n    touch dep-ran\n[confirm]\nr: before\n    touch ran\n");
    let out = p.jig().arg("r").run();
    assert_ne!(out.code, Some(0));
    out.stdout_empty().stderr_has("--yes");
    assert!(!p.exists("ran"), "confirmed recipe ran");
    assert!(!p.exists("dep-ran"), "dependency of a declined recipe ran");
}

#[test]
fn confirm_piped_answer_is_not_trusted() {
    // stdin is not a terminal: the prompt is declined rather than reading a
    // `y` from the pipe (DESIGN.md is silent; `--yes` is the documented way).
    let p = Project::new("[confirm]\nr:\n    touch ran\n");
    let out = p.jig().arg("r").stdin("y\n").run();
    assert_ne!(out.code, Some(0));
    assert!(!p.exists("ran"));
}

/// Answer the prompt on a real terminal, through util-linux `script(1)`.
#[cfg(target_os = "linux")]
fn confirm_on_terminal(answer: &str) -> (Project, String) {
    let p = Project::new("[confirm(\"Deploy it?\")]\nr:\n    touch ran\n");
    let cmd = format!("'{}' r; echo \"rc=$?\" > rc.txt", common::jig_bin().display());
    let out = std::process::Command::new("script")
        .args(["-qec", &cmd, "/dev/null"])
        .current_dir(p.path())
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            child.stdin.take().unwrap().write_all(answer.as_bytes())?;
            child.wait_with_output()
        })
        .expect("script");
    let screen = String::from_utf8_lossy(&out.stdout).into_owned();
    (p, screen)
}

#[cfg(target_os = "linux")]
#[test]
fn confirm_answered_yes_on_a_terminal() {
    require!("script");
    let (p, screen) = confirm_on_terminal("y\n");
    assert!(screen.contains("Deploy it? [y/N]"), "{screen}");
    assert_eq!(p.read("rc.txt"), "rc=0\n", "{screen}");
    assert!(p.exists("ran"));
}

#[cfg(target_os = "linux")]
#[test]
fn confirm_answered_no_on_a_terminal() {
    require!("script");
    for answer in ["n\n", "\n", "nope\n"] {
        let (p, screen) = confirm_on_terminal(answer);
        assert!(screen.contains("Deploy it? [y/N]"), "{screen}");
        assert!(!p.exists("ran"), "answer {answer:?} ran the recipe");
        assert_ne!(p.read("rc.txt"), "rc=0\n");
    }
}

#[test]
fn confirm_on_a_dependency() {
    let p = Project::new("[confirm]\ndanger:\n    touch danger-ran\ntop: danger\n    touch top-ran\n");
    let out = p.jig().arg("top").run();
    assert_ne!(out.code, Some(0));
    assert!(!p.exists("danger-ran") && !p.exists("top-ran"));
    p.jig().args(["-y", "top"]).run().ok();
    assert!(p.exists("danger-ran") && p.exists("top-ran"));
}

#[test]
fn dry_run_does_not_ask_for_confirmation() {
    let p = Project::new("[confirm]\nr:\n    touch ran\n");
    p.jig().args(["-n", "r"]).run().ok().stderr_has("touch ran");
    assert!(!p.exists("ran"));
}

#[test]
fn confirm_shows_in_long_help() {
    let p = Project::new("[confirm(\"Deploy?\")]\nr:\n    echo\n");
    p.jig().args(["r", "--help"]).run().ok().stdout_has("Confirm");
}

#[test]
fn examples_show_in_long_help_only() {
    let p = Project::new(
        "# Thing\n[example(\"jig r --fast\")]\n[example(\"jig r slow\", \"The slow way\")]\nr(mode = \"x\", --fast):\n    echo\n",
    );
    p.jig()
        .args(["r", "--help"])
        .run()
        .ok()
        .stdout_has("jig r --fast")
        .stdout_has("jig r slow")
        .stdout_has("The slow way");
    p.jig().args(["r", "-h"]).run().ok().stdout_lacks("jig r --fast");
}

#[test]
fn doc_attribute_overrides_comment() {
    let p = Project::new("# From comment\n[doc(\"From attribute\")]\nr:\n    echo\n");
    p.jig().arg("--list").run().ok().stdout_has("From attribute").stdout_lacks("From comment");
}

#[test]
fn doc_comment_must_be_adjacent() {
    let p = Project::new("# Detached comment\n\nr:\n    echo\n# Attached\n[group(\"g\")]\ns:\n    echo\n");
    let out = p.jig().arg("--list").run();
    out.ok().stdout_lacks("Detached").stdout_has("Attached");
}

#[test]
fn module_doc_comment_and_doc_attribute() {
    let p = Project::new("# Database things\nmod db\n[doc(\"Infra things\")]\nmod infra\n");
    p.file("db.jig", "m:\n    echo\n");
    p.file("infra.jig", "u:\n    echo\n");
    p.jig().arg("--help").run().ok().stdout_has("Database things").stdout_has("Infra things");
}

#[test]
fn parameter_docs_from_comments() {
    let p = Project::new(
        "r(\n    # Above the param\n    a: string = \"x\",\n    --b: int = 1,  # Trailing\n):\n    echo\n",
    );
    p.jig().args(["r", "--help"]).run().ok().stdout_has("Above the param").stdout_has("Trailing");
}

#[test]
fn aliases_run_the_recipe_and_show_in_help() {
    let p = Project::new(
        "alias b := build\nalias bb := build\n# Build it\nbuild(--release):\n    echo \"release=$release\"\n",
    );
    p.jig().args(["b", "--release"]).run().ok().stdout_is("release=true\n");
    p.jig().arg("bb").run().ok().stdout_is("release=false\n");
    p.jig().arg("--list").run().ok().stdout_has("b");
    p.jig().args(["b", "--help"]).run().ok().stdout_has("Usage: jig build");
}

#[test]
fn module_alias() {
    let p = Project::new("mod m\n");
    p.file("m.jig", "alias s := status\nstatus:\n    echo st\n");
    p.jig().args(["m", "s"]).run().ok().stdout_is("st\n");
}

#[test]
fn alias_name_clash_with_recipe_is_an_error() {
    let p = Project::new("alias a := b\na:\n    echo a\nb:\n    echo b\n");
    let out = p.jig().arg("b").run();
    out.code(1).stderr_has("`a`");
}

#[test]
fn recipe_and_module_with_the_same_name() {
    let p = Project::new("mod db\ndb:\n    echo recipe\n");
    p.file("db.jig", "x:\n    echo module\n");
    let out = p.jig().arg("db").run();
    // Unspecified, but it must not silently pick one: an error is expected.
    out.code(1).stderr_has("db");
}
