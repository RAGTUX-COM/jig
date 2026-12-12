//! Dependencies and exit codes (DESIGN.md 1.3, 1.8).

#[macro_use]
mod common;

use common::Project;

#[test]
fn dependencies_run_in_order_depth_first() {
    let p = Project::new("a:\n    echo a\nb: a\n    echo b\nc:\n    echo c\nd: b c\n    echo d\n");
    p.jig().arg("d").run().ok().stdout_is("a\nb\nc\nd\n");
}

#[test]
fn same_dependency_runs_once() {
    let p = Project::new("a:\n    echo a\nb: a\n    echo b\nc: a\n    echo c\nd: b c a\n    echo d\n");
    p.jig().arg("d").run().ok().stdout_is("a\nb\nc\nd\n");
}

#[test]
fn same_dependency_with_different_arguments_runs_each_time() {
    let p = Project::new("p(x):\n    echo \"p $x\"\nt: (p \"1\") (p \"2\") (p \"1\")\n    echo t\n");
    p.jig().arg("t").run().ok().stdout_is("p 1\np 2\nt\n");
}

#[test]
fn explicit_default_equals_implicit_default_for_dedupe() {
    // `(p)` and `(p "d")` bind the same arguments.
    let p = Project::new("p(x = \"d\"):\n    echo \"p $x\"\nt: p (p \"d\")\n    echo t\n");
    p.jig().arg("t").run().ok().stdout_is("p d\nt\n");
}

#[test]
fn invoked_recipe_is_not_rerun_as_dependency() {
    // `jig a` where nothing depends on a twice; and a dependency equal to an
    // earlier one in a different branch.
    let p = Project::new("base:\n    echo base\nx: base\n    echo x\ny: base x\n    echo y\n");
    p.jig().arg("y").run().ok().stdout_is("base\nx\ny\n");
}

#[test]
fn dependency_arguments_command_line_shape() {
    let p = Project::new(
        "version := \"1.2\"\nbuild(--release, --tag: string = \"none\", target = \"t\"):\n    echo \"build release=$release tag=$tag target=$target\"\nall: (build --release) (build --tag version) (build \"prod\" --tag=\"x\")\n",
    );
    p.jig().arg("all").run().ok().stdout_is(
        "build release=true tag=none target=t\nbuild release=false tag=1.2 target=t\nbuild release=false tag=x target=prod\n",
    );
}

#[test]
fn dependency_arguments_from_parameters() {
    let p = Project::new("leaf(x):\n    echo \"leaf $x\"\ntop(v = \"dv\"): (leaf v)\n    echo top\n");
    p.jig().args(["top", "given"]).run().ok().stdout_is("leaf given\ntop\n");
    p.jig().arg("top").run().ok().stdout_is("leaf dv\ntop\n");
}

#[test]
fn dependency_argument_is_validated() {
    let p = Project::new("leaf(n: int(1..3)):\n    echo \"$n\"\ntop(v = \"9\"): (leaf v)\n    echo top\n");
    let out = p.jig().arg("top").run();
    assert_ne!(out.code, Some(0));
    out.stdout_empty().stderr_has("9");
}

#[test]
fn module_qualified_dependency() {
    let p = Project::new("mod db\nall: db::migrate (db::seed \"x\")\n    echo all\n");
    p.file("db.jig", "migrate:\n    echo migrate; basename \"$(pwd)\"\nseed(f):\n    echo \"seed $f\"\n");
    let out = p.jig().arg("all").run();
    let name = p.path().file_name().unwrap().to_string_lossy().into_owned();
    out.ok().stdout_is(&format!("migrate\n{name}\nseed x\nall\n"));
}

#[test]
fn dependency_inside_module_resolves_in_module() {
    let p = Project::new("build:\n    echo root-build\nmod m\n");
    p.file("m.jig", "build:\n    echo m-build\nall: build\n    echo m-all\n");
    p.jig().args(["m", "all"]).run().ok().stdout_is("m-build\nm-all\n");
}

#[test]
fn nested_module_dependency() {
    let p = Project::new("mod a\nall: a::b::leaf\n    echo all\n");
    p.file("a/mod.jig", "mod b\n");
    p.file("a/b.jig", "leaf:\n    echo leaf\n");
    p.jig().arg("all").run().ok().stdout_is("leaf\nall\n");
}

#[test]
fn failing_dependency_stops_the_run() {
    let p = Project::new("bad:\n    echo bad; exit 3\ngood:\n    echo good\ntop: bad good\n    echo top\n");
    let out = p.jig().arg("top").run();
    out.code(3).stdout_is("bad\n").stderr_has("bad");
}

#[test]
fn exit_code_propagates() {
    let p = Project::new("r(code: int):\n    exit {{code}}\n");
    for code in [1, 2, 3, 42, 126, 127, 255] {
        p.jig().args(["r", &code.to_string()]).run().code(code);
    }
}

#[test]
fn failing_command_in_middle_stops_the_script() {
    let p = Project::new("r:\n    echo one\n    sh -c 'exit 7'\n    echo two\n");
    p.jig().arg("r").run().code(7).stdout_is("one\n");
}

#[cfg(unix)]
#[test]
fn script_killed_by_signal_exits_128_plus_n() {
    let p = Project::new("term:\n    kill -TERM $$\nkill9:\n    kill -KILL $$\nsegv:\n    kill -SEGV $$\n");
    p.jig().arg("term").run().code(128 + 15).stderr_has("signal 15");
    p.jig().arg("kill9").run().code(128 + 9);
    p.jig().arg("segv").run().code(128 + 11);
}

#[test]
fn command_not_found_exit_code() {
    let p = Project::new("r:\n    definitely-not-a-command-xyz\n");
    p.jig().arg("r").run().code(127);
}

#[test]
fn dependency_cycle_is_a_load_error() {
    let p = Project::new("a: b\n    echo a\nb: a\n    echo b\n");
    let out = p.jig().arg("a").run();
    out.code(1).stdout_empty().stderr_has("cycle").stderr_has("jigfile:1:");
}

#[test]
fn self_dependency_is_a_cycle() {
    let p = Project::new("a: a\n    echo a\n");
    p.jig().arg("a").run().code(1).stderr_has("depends on itself").stderr_has("jigfile:1:4");
}

#[test]
fn cross_module_dependency_chain() {
    let p = Project::new("mod m\na: m::b\n    echo a\n");
    p.file("m.jig", "b: c\n    echo b\nc:\n    echo c\n");
    p.jig().arg("a").run().ok().stdout_is("c\nb\na\n");
}

#[test]
fn dependency_on_alias() {
    let p = Project::new("alias b := build\nbuild:\n    echo build\nall: b\n    echo all\n");
    let out = p.jig().arg("all").run();
    // Unspecified whether aliases are valid dependency targets; if accepted
    // they must run the aliased recipe.
    if out.code == Some(0) {
        out.stdout_is("build\nall\n");
    } else {
        out.code(1).stderr_has("b");
    }
}

#[test]
fn dry_run_lists_dependencies_without_running() {
    let p = Project::new("a:\n    touch ran-a\nb: a\n    touch ran-b\n");
    let out = p.jig().args(["-n", "b"]).run();
    out.ok().stdout_empty().stderr_has("touch ran-a").stderr_has("touch ran-b");
    assert!(!p.exists("ran-a") && !p.exists("ran-b"));
}

#[test]
fn deep_dependency_chain() {
    let mut jigfile = String::from("r0:\n    echo 0\n");
    for i in 1..60 {
        jigfile.push_str(&format!("r{i}: r{}\n", i - 1));
    }
    let p = Project::new(&jigfile);
    p.jig().arg("r59").run().ok().stdout_is("0\n");
}
