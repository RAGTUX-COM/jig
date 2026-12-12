//! The command-line surface (DESIGN.md 2), mostly against the demo project.

#[macro_use]
mod common;

use common::{Jig, Project, demo_dir};

fn demo() -> Jig {
    Jig::at(&demo_dir())
}

#[test]
fn version() {
    let expected = format!("jig {}\n", env!("CARGO_PKG_VERSION"));
    demo().arg("--version").run().ok().stdout_is(&expected).stderr_empty();
    demo().arg("-V").run().ok().stdout_is(&expected);
}

#[test]
fn root_short_and_long_help() {
    let short = demo().arg("-h").run();
    short.ok().stderr_empty().stdout_has("Usage: jig").stdout_has("deploy <ENV>").stdout_has("db");
    let long = demo().arg("--help").run();
    long.ok().stdout_has("Usage: jig");
    // `--help` is the long form: it says more.
    assert!(long.stdout().len() > short.stdout().len());
    short.stdout_lacks("_setup");
}

#[test]
fn root_help_lists_groups_modules_and_default() {
    let out = demo().arg("-h").run();
    out.ok()
        .stdout_has("Build:")
        .stdout_has("Deploy:")
        .stdout_has("Modules:")
        .stdout_has("Database tasks")
        .stdout_has("[default]")
        .stdout_has("[alias: b]");
}

#[test]
fn bare_jig_runs_default_in_demo() {
    // `check` is the demo's default: build then test.
    let out = demo().arg("-q").run();
    out.ok().stdout_has("building 1.4.2").stdout_has("testing");
}

#[test]
fn recipe_short_and_long_help() {
    let short = demo().args(["deploy", "-h"]).run();
    short
        .ok()
        .stderr_empty()
        .stdout_has("Usage: jig deploy [OPTIONS] <ENV>")
        .stdout_has("--replicas")
        .stdout_has("possible values: dev, staging, prod")
        .stdout_lacks("Examples:")
        .stdout_lacks("Defined in");
    let long = demo().args(["deploy", "--help"]).run();
    long.ok()
        .stdout_has("Examples:")
        .stdout_has("jig deploy prod --replicas 4 --dry-run")
        .stdout_has("Dependencies:")
        .stdout_has("build --release")
        .stdout_has("Defined in: jigfile:41");
}

#[test]
fn recipe_help_long_description() {
    let short = demo().args(["test", "-h"]).run();
    short.ok().stdout_has("Run the test suite").stdout_lacks("Tests run in parallel");
    demo().args(["test", "--help"]).run().ok().stdout_has("Tests run in parallel");
}

#[test]
fn help_after_arguments_still_shows_help() {
    demo().args(["deploy", "prod", "--help"]).run().ok().stdout_has("Usage: jig deploy");
    demo().args(["deploy", "--replicas", "3", "-h"]).run().ok().stdout_has("Usage: jig deploy");
}

#[test]
fn help_does_not_run_anything() {
    let p = Project::new("[default]\nr:\n    touch ran\n");
    p.jig().arg("-h").run().ok();
    p.jig().args(["r", "-h"]).run().ok();
    p.jig().args(["r", "--help"]).run().ok();
    assert!(!p.exists("ran"));
}

#[test]
fn module_help() {
    let out = demo().args(["db", "-h"]).run();
    out.ok().stdout_has("Usage: jig db <RECIPE>").stdout_has("migrate").stdout_has("Database tasks");
    demo().args(["db", "--help"]).run().ok().stdout_has("Defined in: db.jig");
    demo().args(["db", "migrate", "--help"]).run().ok().stdout_has("Usage: jig db migrate");
}

#[test]
fn module_recipe_runs() {
    demo()
        .args(["db", "migrate", "--env", "staging"])
        .run()
        .ok()
        .stdout_is("migrating postgres://localhost/demo to latest (staging)\n");
    demo()
        .args(["db", "migrate", "v2", "-e", "prod", "--dry-run"])
        .run()
        .ok()
        .stdout_is("migrating postgres://localhost/demo to v2 (prod) --dry-run\n");
}

#[test]
fn module_variables_are_module_local() {
    demo()
        .env("DATABASE_URL", "postgres://elsewhere/db")
        .args(["db", "shell"])
        .run()
        .ok()
        .stdout_is("psql postgres://elsewhere/db\n");
    demo()
        .args(["docker", "push", "-t", "v1"])
        .run()
        .ok()
        .stdout_is("docker build -t registry.example.com/demo:v1\ndocker push registry.example.com/demo:v1\n");
}

#[test]
fn list() {
    let out = demo().arg("--list").run();
    out.ok()
        .stderr_empty()
        .stdout_has("deploy <ENV>")
        .stdout_has("db migrate [TARGET]")
        .stdout_has("docker push")
        .stdout_lacks("_setup");
    demo().arg("-l").run().ok().stdout_is(&out.stdout());
}

#[test]
fn list_a_module() {
    let out = demo().args(["--list", "db"]).run();
    out.ok().stdout_has("db migrate").stdout_lacks("deploy").stdout_lacks("docker");
    demo().args(["--list", "nope"]).run().code(2).stderr_has("nope");
}

#[test]
fn list_empty_jigfile() {
    let p = Project::new("");
    p.jig().arg("--list").run().ok();
    p.jig().run().ok();
}

#[test]
fn dump_is_valid_json_with_the_schema_shape() {
    let out = demo().arg("--dump").run();
    out.ok().stderr_empty();
    let json = out.stdout();
    // A tiny structural check without a JSON dependency: balanced brackets
    // outside strings and the documented fields.
    assert!(json.trim_start().starts_with('{') && json.trim_end().ends_with('}'));
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    for c in json.chars() {
        if in_string {
            match (escaped, c) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '"') => in_string = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '{' | '[' => depth += 1,
            '}' | ']' => depth -= 1,
            _ => {}
        }
        assert!(depth >= 0);
    }
    assert_eq!(depth, 0);
    for field in [
        "\"jigfile\"",
        "\"root\"",
        "\"recipes\"",
        "\"modules\"",
        "\"default_recipe\": \"check\"",
        "\"params\"",
        "\"kind\": \"positional\"",
        "\"kind\": \"option\"",
        "\"env_name\": \"dry_run\"",
        "\"negatable\": true",
        "\"confirm\": true",
        "\"examples\"",
        "\"dependencies\"",
        "\"aliases\"",
        "\"kind\": \"enum\"",
        "\"kind\": \"secret\"",
    ] {
        assert!(json.contains(field), "dump lacks {field}");
    }
}

#[test]
fn dump_parses_with_python_json() {
    require!("python3");
    let out = demo().arg("--dump").run();
    out.ok();
    let p = Project::empty();
    p.file("dump.json", &out.stdout());
    let check = std::process::Command::new("python3")
        .args([
            "-c",
            "import json,sys; d=json.load(open(sys.argv[1])); r=d['root']; \
             names=[x['name'] for x in r['recipes']]; assert 'deploy' in names, names; \
             assert [m['name'] for m in r['modules']]==['db','docker'], r['modules']; \
             dep=[x for x in r['recipes'] if x['name']=='deploy'][0]; \
             ps={p['name']:p for p in dep['params']}; \
             assert ps['replicas']['short']=='r', ps['replicas']; \
             assert ps['env']['type']['values']==['dev','staging','prod']; \
             assert ps['tag']['type']['kind']=='list', ps['tag']",
        ])
        .arg(p.join("dump.json"))
        .output()
        .expect("python3");
    assert!(check.status.success(), "{}", String::from_utf8_lossy(&check.stderr));
}

#[test]
fn show_prints_recipe_source() {
    let out = demo().args(["--show", "deploy"]).run();
    out.ok().stderr_empty().stdout_has("# Deploy a release to an environment\n").stdout_has("deploy(\n");
    assert!(out.stdout().ends_with("then echo \"token supplied\"; fi\n"), "{}", out.stdout());
    demo().args(["--show", "db::migrate"]).run().ok().stdout_has("migrate(");
    demo().args(["--show", "db", "migrate"]).run().ok().stdout_has("migrate(");
    demo().args(["--show", "b"]).run().ok().stdout_has("build(");
}

#[test]
fn show_unknown_recipe() {
    demo().args(["--show", "nope"]).run().code(2).stdout_empty().stderr_has("nope");
    demo().args(["--show", "deplyo"]).run().code(2).stderr_has("`deploy`");
}

#[test]
fn init_writes_a_starter_and_refuses_to_overwrite() {
    let p = Project::empty();
    p.jig().arg("--init").run().ok().stdout_empty();
    assert!(p.exists("jigfile"));
    p.jig().run().ok().stdout_has("hello");
    p.jig().args(["hello", "jig", "--shout"]).run().ok().stdout_is("HELLO JIG\n");
    p.file("jigfile", "mine:\n    echo mine\n");
    let out = p.jig().arg("--init").run();
    out.code(1).stderr_has("already exists");
    assert_eq!(p.read("jigfile"), "mine:\n    echo mine\n");
}

#[test]
fn init_with_a_broken_jigfile_in_a_parent() {
    let p = Project::new("broken(\n");
    p.mkdir("sub");
    p.jig_in("sub").arg("--init").run().ok();
    assert!(p.exists("sub/jigfile"));
}

#[test]
fn dry_run_prints_scripts_and_runs_nothing() {
    let p = Project::new("r(x = \"v\"):\n    touch ran\n    echo {{x}}\n");
    let out = p.jig().args(["-n", "r", "a b"]).run();
    out.ok().stdout_empty().stderr_has("touch ran").stderr_has("echo \"${__jig_x}\"").stderr_has("__jig_x='a b'");
    p.jig().args(["--dry-run", "r"]).run().ok();
    assert!(!p.exists("ran"));
}

/// A dry run prints the scripts without running them. Backticks are still
/// evaluated, because the scripts are built from their output, and the help
/// says so.
#[test]
fn dry_run_still_evaluates_backticks() {
    let p = Project::new("v := `touch evaluated; echo value`\nr:\n    touch ran\n    echo {{v}}\n");
    p.jig().args(["-n", "r"]).run().ok().stdout_empty().stderr_has("__jig_v=value");
    assert!(p.exists("evaluated"), "the backtick was not evaluated");
    assert!(!p.exists("ran"), "the script ran during --dry-run");
    p.jig().arg("--help").run().ok().stdout_has("backtick");
}

#[test]
fn trace_prints_script_then_output() {
    let p = Project::new("r:\n    echo out\n");
    let out = p.jig().args(["-x", "r"]).run();
    out.ok().stdout_is("out\n").stderr_has("echo out");
    p.jig().args(["--trace", "r"]).run().ok().stderr_has("echo out");
}

#[test]
fn quiet_suppresses_headers() {
    let p = Project::new("r:\n    echo out\n");
    let loud = p.jig().arg("r").run();
    loud.ok().stdout_is("out\n").stderr_has("r");
    p.jig().args(["-q", "r"]).run().ok().stdout_is("out\n").stderr_empty();
    p.jig().args(["--quiet", "r"]).run().ok().stderr_empty();
}

#[test]
fn quiet_still_shows_errors() {
    let p = Project::new("r:\n    exit 4\n");
    p.jig().args(["-q", "r"]).run().code(4).stderr_has("error");
}

#[test]
fn quiet_suppresses_warnings() {
    let p = Project::new("unused := \"x\"\nr:\n    echo out\n");
    p.jig().arg("r").run().ok().stderr_has("warning");
    p.jig().args(["-q", "r"]).run().ok().stdout_is("out\n").stderr_empty();
}

#[test]
fn global_options_only_before_the_recipe() {
    let p = Project::new("r(--dry-run, --list, --quiet -q):\n    echo \"$dry_run $list $quiet\"\n");
    // After the recipe they are the recipe's own options.
    p.jig().args(["r", "--dry-run", "--list", "-q"]).run().ok().stdout_is("true true true\n");
    // Before it they are jig's.
    let out = p.jig().args(["--dry-run", "r"]).run();
    out.ok().stdout_empty();
}

#[test]
fn global_option_after_recipe_hints_at_moving_it() {
    let p = Project::new("r:\n    echo\n");
    // Wide terminal: at 80 columns the hint wraps inside its code span
    // (a papercut, see `hint_does_not_wrap_inside_code_span`).
    let out = p.jig().env("COLUMNS", "200").args(["r", "-n"]).run();
    out.code(2).stderr_has("`jig -n r`");
    p.jig().args(["r", "--yes"]).run().code(2).stderr_has("before the recipe name");
}

#[test]
fn hint_does_not_wrap_inside_code_span() {
    let p = Project::new("r:\n    echo\n");
    p.jig().args(["r", "-n"]).run().code(2).stderr_has("`jig -n r`");
}

#[test]
fn recipe_option_named_like_global_color() {
    demo().args(["-n", "test", "--no-color"]).run().ok();
    demo().args(["--color", "never", "-n", "test", "--color=false"]).run().ok();
}

#[test]
fn double_dash_before_recipe() {
    let p = Project::new("r:\n    echo r\n");
    p.jig().args(["--", "r"]).run().ok().stdout_is("r\n");
}

#[test]
fn unknown_recipe_did_you_mean() {
    let out = demo().arg("deplyo").run();
    out.code(2).stdout_empty().stderr_has("unknown recipe `deplyo`").stderr_has("`deploy`");
    demo().args(["db", "migrat"]).run().code(2).stderr_has("`migrate`");
    demo().arg("dbb").run().code(2).stderr_has("`db`");
}

#[test]
fn unknown_global_option() {
    demo().arg("--frobnicate").run().code(2).stdout_empty().stderr_has("--frobnicate");
}

#[test]
fn global_option_did_you_mean() {
    let out = demo().arg("--lsit").run();
    out.code(2).stderr_has("--lsit");
}

#[test]
fn usage_errors_exit_2_and_print_usage() {
    let out = demo().args(["deploy", "prd"]).run();
    out.code(2)
        .stdout_empty()
        .stderr_has("error:")
        .stderr_has("did you mean `prod`")
        .stderr_has("Usage: jig deploy")
        .stderr_has("jig deploy --help");
}

#[test]
fn conflicting_commands_are_a_usage_error() {
    demo().args(["--list", "--dump"]).run().code(2);
}

#[test]
fn port_zero_is_rejected() {
    // Unspecified; `--port` must be 1..=65535 and omitting it picks a port.
    demo().args(["--ui", "--no-open", "--port", "0"]).run().code(2);
    demo().args(["--ui", "--no-open", "--port", "x"]).run().code(2);
}

#[test]
fn completions_command_does_not_crash() {
    let out = demo().args(["--completions", "bash"]).run();
    out.stderr_lacks("panicked");
}

#[test]
fn broken_jigfile_still_allows_version_and_init() {
    let p = Project::new("broken(\n");
    p.jig().arg("--version").run().ok();
    p.jig().arg("--list").run().code(1).stderr_has("jigfile:1:");
    p.jig().arg("anything").run().code(1);
}

#[test]
fn help_with_broken_jigfile_mentions_the_errors() {
    let p = Project::new("broken(\n");
    let out = p.jig().arg("--help").run();
    let all = format!("{}{}", out.stdout(), out.stderr());
    assert!(all.contains("jigfile:1:"), "no hint that the jigfile is broken:\n{all}");
}

#[test]
fn closed_stdout_pipe_does_not_panic() {
    // `jig --list | head -1` and friends.
    for args in [&["--list"][..], &["--help"], &["--dump"], &["--show", "deploy"], &["deploy", "--help"]] {
        let mut cmd = demo().args(args.iter().copied()).command();
        cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        drop(child.stdout.take()); // close the read end immediately
        let out = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!stderr.contains("panicked"), "{args:?}: {stderr}");
        assert!(out.status.code().is_some(), "{args:?} killed by a signal: {:?}", out.status);
    }
}

#[test]
fn closed_pipe_with_head() {
    require!("sh", "head");
    let bin = common::jig_bin();
    let out = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("'{}' --list | head -1; echo \"rc=${{PIPESTATUS:-x}}\"", bin.display()))
        .current_dir(demo_dir())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("panicked"), "{stderr}");
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("Recipes:"));
}
