//! The fixtures in `examples/demo` parse cleanly and have the expected content.

use super::support::*;
use jig_model::ast::*;

const JIGFILE: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/demo/jigfile"));
const DB: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/demo/db.jig"));
const CONTAINERS: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/demo/containers.jig"));

pub(crate) const DEMOS: [(&str, &str); 3] = [("jigfile", JIGFILE), ("db.jig", DB), ("containers.jig", CONTAINERS)];

fn recipes(items: &[Item]) -> Vec<&Recipe> {
    items
        .iter()
        .filter_map(|i| match i {
            Item::Recipe(r) => Some(r),
            _ => None,
        })
        .collect()
}

fn find<'a>(items: &'a [Item], name: &str) -> &'a Recipe {
    recipes(items).into_iter().find(|r| r.name.node == name).unwrap_or_else(|| panic!("no recipe `{name}`"))
}

/// Name, whether it is an option, short, type, default and doc of each parameter.
fn signature(r: &Recipe) -> Vec<(String, bool, Option<char>, String, String, String)> {
    r.params
        .iter()
        .map(|p| {
            let (option, short) = match &p.kind {
                ParamKind::Positional => (false, None),
                ParamKind::Option { short } => (true, short.as_ref().map(|s| s.node)),
            };
            (
                p.name.node.clone(),
                option,
                short,
                p.ty.as_ref().map(show_type).unwrap_or_default(),
                p.default.as_ref().map(show).unwrap_or_default(),
                p.doc.clone().unwrap_or_default(),
            )
        })
        .collect()
}

fn row(
    name: &str,
    option: bool,
    short: Option<char>,
    ty: &str,
    default: &str,
    doc: &str,
) -> (String, bool, Option<char>, String, String, String) {
    (name.to_string(), option, short, ty.to_string(), default.to_string(), doc.to_string())
}

#[test]
fn demo_files_parse_without_diagnostics() {
    for (name, src) in DEMOS {
        let items = ok(src);
        assert!(!items.is_empty(), "{name} has no items");
    }
}

#[test]
fn demo_files_parse_with_crlf_line_endings() {
    for (_, src) in DEMOS {
        let crlf = src.replace('\n', "\r\n");
        let unix = ok(src);
        let dos = ok(&crlf);
        assert_eq!(unix.len(), dos.len());
        // Everything but the spans is identical.
        for (a, b) in recipes(&unix).into_iter().zip(recipes(&dos)) {
            assert_eq!(a.name.node, b.name.node);
            assert_eq!(a.doc, b.doc);
            assert_eq!(signature(a), signature(b));
            assert_eq!(show_body(&a.body), show_body(&b.body));
            assert_eq!(
                a.deps.iter().map(show_dep).collect::<Vec<_>>(),
                b.deps.iter().map(show_dep).collect::<Vec<_>>()
            );
        }
    }
}

#[test]
fn jigfile_items() {
    let items = ok(JIGFILE);
    assert_eq!(items.len(), 15);

    let Item::Setting(shell) = &items[0] else { panic!() };
    assert_eq!(shell.name.node, "shell");
    assert_eq!(show(shell.value.as_ref().unwrap()), r#"["bash", "-euo", "pipefail", "-c"]"#);

    let Item::Variable(version) = &items[1] else { panic!() };
    assert_eq!(
        (version.name.node.as_str(), version.export, show(&version.value)),
        ("version", false, "`echo 1.4.2`".to_string())
    );
    // The file's leading comment is separated by a blank line, so it documents nothing.
    assert_eq!(version.doc, None);

    let Item::Variable(app) = &items[2] else { panic!() };
    assert_eq!((app.name.node.as_str(), app.export, show(&app.value)), ("APP_NAME", true, "\"demo\"".to_string()));

    let Item::Variable(out_dir) = &items[3] else { panic!() };
    assert_eq!(show(&out_dir.value), "(/ \"out\" os())");

    let Item::Module(db) = &items[4] else { panic!() };
    assert_eq!((db.name.node.as_str(), db.doc.as_deref(), db.path.is_none()), ("db", Some("Database tasks"), true));

    let Item::Module(docker) = &items[5] else { panic!() };
    assert_eq!(docker.name.node, "docker");
    assert_eq!(docker.doc.as_deref(), Some("Container image tasks"));
    assert_eq!(docker.path.as_ref().unwrap().node, "containers.jig");
    assert_eq!(docker.attributes.len(), 1);
    assert_eq!(docker.attributes[0].name.node, "group");
    assert_eq!(show(&docker.attributes[0].args[0]), "\"deploy\"");

    let Item::Alias(b) = &items[6] else { panic!() };
    assert_eq!((b.name.node.as_str(), b.target.node.as_str()), ("b", "build"));

    let names: Vec<&str> = recipes(&items).iter().map(|r| r.name.node.as_str()).collect();
    assert_eq!(names, ["build", "test", "deploy", "fmt", "greet", "clean", "_setup", "check"]);
}

#[test]
fn jigfile_build_and_test() {
    let items = ok(JIGFILE);

    let build = find(&items, "build");
    assert_eq!(build.doc.as_deref(), Some("Compile the project"));
    assert_eq!(
        signature(build),
        [
            row("release", true, None, "", "", ""),
            row("target", true, None, "\"linux\" | \"macos\" | \"windows\"", "os()", ""),
        ]
    );
    assert_eq!(show_body(&build.body), "echo \"building <version> for $target\" <--release>");
    assert_eq!(text(JIGFILE, build.span), "build(--release, --target: \"linux\" | \"macos\" | \"windows\" = os()):");

    let test = find(&items, "test");
    assert_eq!(
        test.doc.as_deref(),
        Some("Run the test suite\n\nTests run in parallel. Pass a filter to run a subset.")
    );
    assert_eq!(
        test.attributes.iter().map(|a| a.name.node.as_str()).collect::<Vec<_>>(),
        ["group", "example", "example"]
    );
    assert_eq!(
        test.attributes[2].args.iter().map(show).collect::<Vec<_>>(),
        ["\"jig test --nocapture\"", "\"Show output from passing tests\""]
    );
    assert_eq!(
        signature(test),
        [
            row("filter", false, None, "string", "\"\"", "Only run tests matching this"),
            row("jobs", true, Some('j'), "int(1..)", "num_cpus()", "Parallel test threads"),
            row("nocapture", true, None, "", "", "Show test output"),
            row("color", true, None, "bool", "true", "Colour the test output"),
        ]
    );
    assert_eq!(test.deps.iter().map(show_dep).collect::<Vec<_>>(), ["build"]);
    assert_eq!(show_body(&test.body), "echo \"testing\" <filter> <--jobs> <--nocapture>");
}

#[test]
fn jigfile_deploy() {
    let items = ok(JIGFILE);
    let deploy = find(&items, "deploy");
    assert_eq!(deploy.doc.as_deref(), Some("Deploy a release to an environment"));
    assert_eq!(
        deploy.attributes.iter().map(|a| a.name.node.as_str()).collect::<Vec<_>>(),
        ["group", "confirm", "example"]
    );
    assert_eq!(show(&deploy.attributes[1].args[0]), "\"Deploy <version> to <env>?\"");

    assert_eq!(deploy.params.len(), 8);
    assert_eq!(
        signature(deploy),
        [
            row("env", false, None, "\"dev\" | \"staging\" | \"prod\"", "", "Target environment"),
            row("branch", true, Some('b'), "choices(`printf 'main\\ndevelop\\n'`)", "\"main\"", "Branch to deploy"),
            row("replicas", true, Some('r'), "int(1..16)", "2", "Instances to run"),
            row("ratio", true, None, "float(0.0..1.0)", "0.5", "Share of traffic to shift"),
            row("tag", true, Some('t'), "[string]", "[]", "Extra image tags (repeatable)"),
            row("config", true, Some('c'), "path", "\"deploy.toml\"", "Deployment config"),
            row("token", true, None, "secret", "env(\"DEPLOY_TOKEN\", \"\")", "API token"),
            row("dry-run", true, None, "", "", "Print the plan, change nothing"),
        ]
    );
    assert_eq!(deploy.params[2].ty.as_ref().unwrap().kind, TypeKind::Int { min: Some(1), max: Some(16) });
    assert_eq!(deploy.params[3].ty.as_ref().unwrap().kind, TypeKind::Float { min: Some(0.0), max: Some(1.0) });
    assert_eq!(
        text(JIGFILE, deploy.params[1].span),
        "--branch -b: choices(`printf 'main\\ndevelop\\n'`)\n        = \"main\""
    );
    // The backtick keeps its backslashes: they are for `printf`, not for jig.
    let TypeKind::Choices(source) = &deploy.params[1].ty.as_ref().unwrap().kind else { panic!() };
    assert_eq!(source.kind, ExprKind::Backtick(vec![StrPart::Lit("printf 'main\\ndevelop\\n'".to_string())]));

    assert_eq!(deploy.deps.iter().map(show_dep).collect::<Vec<_>>(), ["build(--release)", "test"]);
    assert_eq!(
        show_body(&deploy.body),
        "echo \"deploying to $env on <branch>\" <--replicas> <--tag> <--dry-run>\nif [ -n \"$token\" ]; then echo \"token supplied\"; fi"
    );
    assert!(text(JIGFILE, deploy.span).starts_with("deploy(\n    env:"));
    assert!(text(JIGFILE, deploy.span).ends_with("\n):"));
}

#[test]
fn jigfile_remaining_recipes() {
    let items = ok(JIGFILE);

    let fmt = find(&items, "fmt");
    assert_eq!(signature(fmt), [row("files", false, None, "[path]", "[\".\"]", "")]);
    assert_eq!(show_body(&fmt.body), "echo formatting <files>");

    let greet = find(&items, "greet");
    assert_eq!(greet.doc.as_deref(), Some("Print a greeting, written in Python"));
    assert_eq!(
        signature(greet),
        [row("name", false, None, "string", "\"world\"", ""), row("shout", true, None, "", "", "")]
    );
    assert_eq!(
        show_body(&greet.body),
        "#!/usr/bin/env python3\nimport os\nmsg = f\"hello {os.environ['name']}\"\nprint(msg.upper() if os.environ[\"shout\"] == \"true\" else msg)"
    );
    assert_eq!(greet.body.fragments.len(), 1);

    let clean = find(&items, "clean");
    assert_eq!(clean.doc.as_deref(), Some("Remove build output"));
    assert_eq!(clean.attributes.len(), 1);
    assert!(clean.attributes[0].name.node == "confirm" && clean.attributes[0].args.is_empty());
    assert_eq!(show_body(&clean.body), "echo \"removing <out_dir>\"");

    let setup = find(&items, "_setup");
    assert_eq!(setup.doc, None);
    assert_eq!(setup.attributes[0].name.node, "private");

    let check = find(&items, "check");
    assert_eq!(check.doc.as_deref(), Some("Everything needed before a release"));
    assert_eq!(check.attributes[0].name.node, "default");
    assert_eq!(check.deps.iter().map(show_dep).collect::<Vec<_>>(), ["build", "test"]);
    assert!(check.body.is_empty());
    assert_eq!(text(JIGFILE, check.span), "check:");
}

#[test]
fn db_module() {
    let items = ok(DB);
    assert_eq!(items.len(), 5);
    let Item::Variable(url) = &items[0] else { panic!() };
    assert_eq!(show(&url.value), "env(\"DATABASE_URL\", \"postgres://localhost/demo\")");
    assert_eq!(url.doc, None);

    let migrate = find(&items, "migrate");
    assert_eq!(migrate.doc.as_deref(), Some("Apply pending migrations"));
    assert_eq!(
        signature(migrate),
        [
            row("target", false, None, "string", "\"latest\"", "Migration to stop at"),
            row("env", true, Some('e'), "\"dev\" | \"staging\" | \"prod\"", "\"dev\"", "Target environment"),
            row("dry-run", true, None, "", "", "Print SQL without executing"),
        ]
    );
    assert_eq!(show_body(&migrate.body), "echo \"migrating <url> to <target> ($env)\" <--dry-run>");

    let rollback = find(&items, "rollback");
    assert_eq!(signature(rollback), [row("steps", true, Some('n'), "int(1..)", "1", "")]);
    assert_eq!(rollback.params[0].ty.as_ref().unwrap().kind, TypeKind::Int { min: Some(1), max: None });

    let seed = find(&items, "seed");
    assert_eq!(signature(seed), [row("files", false, None, "[path]", "", "")]);
    assert_eq!(seed.deps.iter().map(show_dep).collect::<Vec<_>>(), ["migrate"]);

    let shell = find(&items, "shell");
    assert_eq!(shell.doc.as_deref(), Some("Open a database shell"));
    assert_eq!(show_body(&shell.body), "echo \"psql <url>\"");
}

#[test]
fn containers_module() {
    let items = ok(CONTAINERS);
    assert_eq!(items.len(), 3);
    let Item::Variable(registry) = &items[0] else { panic!() };
    assert_eq!(show(&registry.value), "\"registry.example.com\"");

    let build = find(&items, "build");
    assert_eq!(build.doc.as_deref(), Some("Build the image"));
    assert_eq!(
        signature(build),
        [row("tag", true, Some('t'), "string", "\"latest\"", ""), row("no-cache", true, None, "bool", "false", ""),]
    );
    assert_eq!(show_body(&build.body), "echo \"docker build -t <registry>/demo:<tag>\" <--no-cache>");

    let push = find(&items, "push");
    assert_eq!(push.deps.iter().map(show_dep).collect::<Vec<_>>(), ["build(--tag tag)"]);
    let DepArg::Value(tag) = &push.deps[0].args[1] else { panic!() };
    assert_eq!(tag.kind, ExprKind::Var("tag".to_string()));
    assert_eq!(text(CONTAINERS, push.deps[0].span), "(build --tag tag)");
}
