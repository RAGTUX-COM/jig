//! Odd inputs: empty, huge, CRLF, non-UTF-8, unreadable files.

#[macro_use]
mod common;

use common::Project;
use std::time::Duration;

#[test]
fn empty_jigfile() {
    let p = Project::new("");
    p.jig().run().ok().stdout_has("Usage:");
    p.jig().arg("--list").run().ok();
    p.jig().arg("--dump").run().ok().stdout_has("\"recipes\": []");
    p.jig().arg("x").run().code(2).stderr_has("unknown recipe `x`");
}

#[test]
fn comments_only_jigfile() {
    let p = Project::new("# just a comment\n\n# another\n");
    p.jig().arg("--list").run().ok();
}

#[test]
fn no_trailing_newline() {
    let p = Project::new("a:\n    echo no-eol");
    p.jig().arg("a").run().ok().stdout_is("no-eol\n");
}

#[test]
fn crlf_jigfile() {
    let p = Project::new(
        "v := \"x\"\r\nmod m\r\n# Doc line\r\na(x: string = \"v\"):\r\n    printf '[%s]' \"$x\" {{v}}\r\n    printf '\\n'\r\nb: a\r\n",
    );
    p.file("m.jig", "w:\r\n    printf 'm'\r\n");
    p.jig().arg("b").run().ok().stdout_is("[v][x]\n");
    p.jig().args(["m", "w"]).run().ok().stdout_is("m");
    p.jig().arg("--list").run().ok().stdout_has("Doc line").stdout_lacks("\r");
    p.jig().args(["a", "--help"]).run().ok().stdout_lacks("\r");
}

#[test]
fn crlf_in_shebang_recipe() {
    require!("bash");
    let p = Project::new("a:\r\n    #!/usr/bin/env bash\r\n    echo \"[$BASH_VERSINFO]\" | tr -d '0-9'\r\n");
    p.jig().arg("a").run().ok().stdout_is("[]\n");
}

#[test]
fn non_utf8_jigfile() {
    let p = Project::empty();
    p.bytes("jigfile", b"# caf\xe9\na:\n    echo hi\n");
    p.jig().arg("a").run().code(1).stderr_lacks("panicked").stderr_has("jigfile");
}

#[test]
fn utf8_bom_jigfile() {
    let p = Project::empty();
    p.bytes("jigfile", b"\xef\xbb\xbfa:\n    echo bom\n");
    let out = p.jig().arg("a").run();
    // Unspecified; a BOM should either be ignored or reported, never panic.
    out.stderr_lacks("panicked");
    if out.code == Some(0) {
        out.stdout_is("bom\n");
    }
}

#[cfg(unix)]
#[test]
fn unreadable_jigfile() {
    use std::os::unix::fs::PermissionsExt;
    let p = Project::new("a:\n    echo hi\n");
    std::fs::set_permissions(p.join("jigfile"), std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(p.join("jigfile")).is_ok() {
        eprintln!("skipping: running as root, permissions are not enforced");
        return;
    }
    let out = p.jig().arg("a").run();
    std::fs::set_permissions(p.join("jigfile"), std::fs::Permissions::from_mode(0o644)).unwrap();
    out.code(1).stderr_has("jigfile").stderr_has("ermission");
}

#[cfg(unix)]
#[test]
fn unreadable_module() {
    use std::os::unix::fs::PermissionsExt;
    let p = Project::new("mod m\nroot:\n    echo root\n");
    p.file("m.jig", "x:\n    echo\n");
    std::fs::set_permissions(p.join("m.jig"), std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(p.join("m.jig")).is_ok() {
        return;
    }
    let out = p.jig().arg("root").run();
    std::fs::set_permissions(p.join("m.jig"), std::fs::Permissions::from_mode(0o644)).unwrap();
    out.code(1).stderr_has("m.jig").stderr_lacks("panicked");
}

#[test]
fn module_path_is_a_directory() {
    let p = Project::new("mod m \"somedir\"\n");
    p.mkdir("somedir");
    p.jig().arg("--list").run().code(1).stderr_has("somedir").stderr_lacks("panicked");
}

#[test]
fn module_importing_itself() {
    let p = Project::new("import \"jigfile\"\na:\n    echo\n");
    let out = p.jig().arg("--list").run();
    out.code(1).stderr_lacks("panicked");
}

#[test]
fn module_cycle() {
    let p = Project::new("mod a\n");
    p.file("a.jig", "mod b \"b.jig\"\n");
    p.file("b.jig", "mod a \"a.jig\"\n");
    let out = p.jig().arg("--list").timeout(Duration::from_secs(20)).run();
    assert!(!out.timed_out, "module cycle hangs");
    out.code(1).stderr_lacks("panicked");
}

#[test]
fn import_cycle() {
    let p = Project::new("import \"a.jig\"\n");
    p.file("a.jig", "import \"b.jig\"\n");
    p.file("b.jig", "import \"a.jig\"\n");
    let out = p.jig().arg("--list").timeout(Duration::from_secs(20)).run();
    assert!(!out.timed_out, "import cycle hangs");
    out.code(1).stderr_lacks("panicked");
}

#[test]
fn very_long_lines() {
    let doc = "d".repeat(20_000);
    let value = "v".repeat(50_000);
    let p = Project::new(&format!("# {doc}\nlong := \"{value}\"\na:\n    echo {{{{long}}}} | wc -c\n"));
    p.jig().arg("a").run().ok().stdout_has("50001");
    let out = p.jig().arg("--list").run();
    out.ok();
    p.jig().args(["a", "--help"]).run().ok();
}

#[test]
fn long_error_line_is_rendered() {
    let p = Project::new(&format!("x := \"{}\" + nope\n", "a".repeat(5000)));
    p.jig().arg("--list").run().code(1).stderr_has("unknown variable `nope`").stderr_lacks("panicked");
}

#[test]
fn deeply_nested_expression() {
    let depth = 500;
    let expr = format!("{}1{}", "(".repeat(depth), ")".repeat(depth));
    let p = Project::new(&format!("x := {expr}\na:\n    echo {{{{x}}}}\n"));
    let out = p.jig().arg("a").run();
    // Either works or is a clean error; a stack overflow is a crash.
    assert!(out.signal.is_none(), "crashed with signal {:?}", out.signal);
    out.stderr_lacks("overflow");
}

#[test]
fn very_deeply_nested_expression() {
    let depth = 100_000;
    let expr = format!("{}1{}", "(".repeat(depth), ")".repeat(depth));
    let p = Project::new(&format!("x := {expr}\n"));
    let out = p.jig().arg("--list").run();
    assert!(out.signal.is_none(), "crashed with signal {:?}: {}", out.signal, out.stderr());
}

#[test]
fn deeply_nested_list_type_and_brackets() {
    let p = Project::new(&format!("x := {}{}\n", "[".repeat(50_000), "]".repeat(50_000)));
    let out = p.jig().arg("--list").run();
    assert!(out.signal.is_none(), "crashed with signal {:?}", out.signal);
}

#[test]
fn many_parameters() {
    let params: Vec<String> = (0..200).map(|i| format!("--p{i}: int = {i}")).collect();
    let p = Project::new(&format!("r({}):\n    echo \"$p0 $p199\"\n", params.join(", ")));
    p.jig().args(["r", "--p199", "7"]).run().ok().stdout_is("0 7\n");
    p.jig().args(["r", "--help"]).run().ok().stdout_has("--p199");
}

/// Thousands of recipes: help, list and a run stay fast.
#[test]
fn huge_jigfile_is_fast() {
    let mut jigfile = String::new();
    for i in 0..5000 {
        jigfile.push_str(&format!(
            "# Recipe number {i}\n[group(\"g{}\")]\nr{i}(x: string = \"v\", --n: int(1..100) = 5, --e: \"a\" | \"b\" = \"a\"):{}\n    echo {i} {{{{x}}}}\n",
            i % 10,
            if i > 0 && i % 50 != 0 { format!(" r{}", i - 1) } else { String::new() }
        ));
    }
    let p = Project::new(&jigfile);
    let limit = Duration::from_secs(10); // debug build, shared CI machine
    for args in [vec!["--help"], vec!["--list"], vec!["-q", "r10"], vec!["r4999", "--help"], vec!["--dump"]] {
        let out = p.jig().args(&args).run();
        out.ok();
        eprintln!("timing: 5000 recipes, jig {}: {:?}", args.join(" "), out.elapsed);
        assert!(out.elapsed < limit, "jig {args:?} took {:?}", out.elapsed);
    }
    let out = p.jig().args(["-q", "r4999"]).run();
    out.ok();
    assert_eq!(out.lines().len(), 50);
}

#[test]
fn dependency_depth_limit() {
    // Unspecified: the engine caps dependency nesting at 100 levels.
    let mut jigfile = String::from("r0:\n    echo 0\n");
    for i in 1..150 {
        jigfile.push_str(&format!("r{i}: r{}\n", i - 1));
    }
    let p = Project::new(&jigfile);
    let out = p.jig().arg("r149").run();
    assert!(out.signal.is_none());
    if out.code != Some(0) {
        out.code(1).stderr_has("nested");
    }
}

#[test]
fn recipe_writing_lots_to_stderr_and_stdout_concurrently() {
    let p = Project::new(
        "r:\n    i=0\n    while [ $i -lt 20000 ]; do echo \"out $i\"; echo \"err $i\" >&2; i=$((i+1)); done\n",
    );
    let out = p.jig().args(["-q", "r"]).run();
    out.ok();
    assert_eq!(out.stdout().lines().count(), 20000);
    assert_eq!(out.stderr().lines().count(), 20000);
}

#[test]
fn working_directory_removed_before_run() {
    let p = Project::new("[no-cd]\nr:\n    echo ran\n");
    p.mkdir("gone");
    let mut cmd = p.jig_in("gone").arg("r").command();
    std::fs::remove_dir(p.join("gone")).unwrap();
    // The spawn itself fails when the cwd does not exist; nothing to test
    // unless the OS allows it.
    if let Ok(out) = cmd.output() {
        assert!(!String::from_utf8_lossy(&out.stderr).contains("panicked"));
    }
}
