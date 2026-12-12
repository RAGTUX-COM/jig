//! Recipe headers: parameters, types and dependencies.

use super::support::*;
use jig_model::ast::*;

#[test]
fn minimal_recipe() {
    let src = "build:\n";
    let r = recipe(src);
    assert_eq!(r.name.node, "build");
    assert_eq!(text(src, r.name.span), "build");
    assert!(r.params.is_empty() && r.deps.is_empty() && r.attributes.is_empty());
    assert_eq!(r.doc, None);
    assert!(r.body.is_empty());
    assert_eq!(text(src, r.span), "build:");
}

#[test]
fn header_span_runs_from_the_name_to_the_colon() {
    let src = "# Doc\n[private]\ntest(a, --b): build (c d)  # trailing\n    echo\n";
    let r = recipe(src);
    assert_eq!(text(src, r.span), "test(a, --b):");
    let src = "deploy(\n    env,\n) : build\n";
    assert_eq!(text(src, recipe(src).span), "deploy(\n    env,\n) :");
}

#[test]
fn empty_parameter_list() {
    assert!(recipe("build():\n").params.is_empty());
    assert!(recipe("build(\n):\n").params.is_empty());
    assert!(recipe("build (  ) :\n").params.is_empty());
}

#[test]
fn positional_parameters() {
    let src = "r(target)";
    let p = param("target");
    assert_eq!(p.name.node, "target");
    assert_eq!(p.kind, ParamKind::Positional);
    assert!(p.ty.is_none() && p.default.is_none() && p.doc.is_none());
    assert_eq!(text(src, p.span), "target");

    let p = param("name: string = \"world\"");
    assert_eq!(show_type(p.ty.as_ref().unwrap()), "string");
    assert_eq!(show(p.default.as_ref().unwrap()), "\"world\"");
    assert_eq!(text("r(name: string = \"world\"", p.span), "name: string = \"world\"");

    let p = param("name = \"world\"");
    assert!(p.ty.is_none());
    assert_eq!(show(p.default.as_ref().unwrap()), "\"world\"");
}

#[test]
fn options() {
    let src = "r(--dry-run -n: int = 1):";
    let p = param("--dry-run -n: int = 1");
    assert_eq!(p.name.node, "dry-run");
    assert_eq!(text(src, p.name.span), "dry-run");
    let ParamKind::Option { short: Some(short) } = &p.kind else { panic!() };
    assert_eq!(short.node, 'n');
    assert_eq!(text(src, short.span), "n");
    assert_eq!(show_type(p.ty.as_ref().unwrap()), "int");
    assert_eq!(show(p.default.as_ref().unwrap()), "1");
    assert_eq!(text(src, p.span), "--dry-run -n: int = 1");
}

#[test]
fn flag_without_short_type_or_default() {
    let p = param("--release");
    assert_eq!(p.name.node, "release");
    assert_eq!(p.kind, ParamKind::Option { short: None });
    assert!(p.ty.is_none() && p.default.is_none());
}

#[test]
fn option_shapes() {
    let p = param("--no-cache: bool = false");
    assert_eq!(p.name.node, "no-cache");
    assert_eq!(p.kind, ParamKind::Option { short: None });
    assert_eq!(show(p.default.as_ref().unwrap()), "false");

    let p = param("--jobs -J");
    assert!(matches!(&p.kind, ParamKind::Option { short: Some(s) } if s.node == 'J'));

    let p = param("--color = true");
    assert!(p.ty.is_none());
    assert_eq!(show(p.default.as_ref().unwrap()), "true");

    // A default may be negative and need not be spaced out.
    let p = param("--level -l:int=-1");
    assert!(matches!(&p.kind, ParamKind::Option { short: Some(s) } if s.node == 'l'));
    assert_eq!(show(p.default.as_ref().unwrap()), "-1");
}

#[test]
fn several_parameters() {
    let r = recipe("build(a, b: int, --c, --d -e: [string] = [], f = 1,):\n");
    let names: Vec<&str> = r.params.iter().map(|p| p.name.node.as_str()).collect();
    assert_eq!(names, ["a", "b", "c", "d", "f"]);
    let positional: Vec<bool> = r.params.iter().map(|p| p.kind == ParamKind::Positional).collect();
    assert_eq!(positional, [true, true, false, false, true]);
}

#[test]
fn defaults_are_expressions() {
    let r =
        recipe("r(a = env(\"A\", \"\"), --b: int = num_cpus(), c = a + \"/x\", d = if a == \"\" { 1 } else { 2 }):\n");
    let defaults: Vec<String> = r.params.iter().map(|p| show(p.default.as_ref().unwrap())).collect();
    assert_eq!(defaults, ["env(\"A\", \"\")", "num_cpus()", "(+ a \"/x\")", "(if (== a \"\") 1 2)"]);
}

#[test]
fn a_parameter_may_span_lines() {
    let src = "deploy(\n    --branch -b: choices(`git branch`)\n        = \"main\",   # Branch to deploy\n):\n";
    let r = recipe(src);
    let p = &r.params[0];
    assert_eq!(show_type(p.ty.as_ref().unwrap()), "choices(`git branch`)");
    assert_eq!(show(p.default.as_ref().unwrap()), "\"main\"");
    assert_eq!(p.doc.as_deref(), Some("Branch to deploy"));
    assert_eq!(text(src, p.span), "--branch -b: choices(`git branch`)\n        = \"main\"");
}

// ---- types -------------------------------------------------------------------------

#[test]
fn simple_types() {
    assert_eq!(ty("string"), "string");
    assert_eq!(ty("int"), "int");
    assert_eq!(ty("float"), "float");
    assert_eq!(ty("bool"), "bool");
    assert_eq!(ty("path"), "path");
    assert_eq!(ty("secret"), "secret");
}

#[test]
fn integer_ranges() {
    assert_eq!(param("n: int(1..16)").ty.unwrap().kind, TypeKind::Int { min: Some(1), max: Some(16) });
    assert_eq!(param("n: int(1..)").ty.unwrap().kind, TypeKind::Int { min: Some(1), max: None });
    assert_eq!(param("n: int(..16)").ty.unwrap().kind, TypeKind::Int { min: None, max: Some(16) });
    assert_eq!(param("n: int(-5..5)").ty.unwrap().kind, TypeKind::Int { min: Some(-5), max: Some(5) });
    assert_eq!(param("n: int(-5..-1)").ty.unwrap().kind, TypeKind::Int { min: Some(-5), max: Some(-1) });
    assert_eq!(param("n: int( 1 .. 16 )").ty.unwrap().kind, TypeKind::Int { min: Some(1), max: Some(16) });
    assert_eq!(param("n: int").ty.unwrap().kind, TypeKind::Int { min: None, max: None });
}

#[test]
fn float_ranges() {
    assert_eq!(param("n: float(0.0..1.0)").ty.unwrap().kind, TypeKind::Float { min: Some(0.0), max: Some(1.0) });
    assert_eq!(param("n: float(-0.5..)").ty.unwrap().kind, TypeKind::Float { min: Some(-0.5), max: None });
    assert_eq!(param("n: float(..2.5)").ty.unwrap().kind, TypeKind::Float { min: None, max: Some(2.5) });
    assert_eq!(param("n: float(0..1)").ty.unwrap().kind, TypeKind::Float { min: Some(0.0), max: Some(1.0) });
    assert_eq!(param("n: float").ty.unwrap().kind, TypeKind::Float { min: None, max: None });
}

#[test]
fn path_kinds() {
    assert_eq!(ty("path(exists)"), "path(exists)");
    assert_eq!(ty("path(file)"), "path(file)");
    assert_eq!(ty("path(dir)"), "path(dir)");
}

#[test]
fn enums() {
    let src = "r(p: \"dev\" | 'staging' |\n \"prod\"):\n";
    let r = recipe(src);
    let t = r.params[0].ty.as_ref().unwrap();
    let TypeKind::Enum(values) = &t.kind else { panic!() };
    assert_eq!(values.iter().map(|v| v.node.as_str()).collect::<Vec<_>>(), ["dev", "staging", "prod"]);
    assert_eq!(values.iter().map(|v| text(src, v.span)).collect::<Vec<_>>(), ["\"dev\"", "'staging'", "\"prod\""]);
    assert_eq!(text(src, t.span), "\"dev\" | 'staging' |\n \"prod\"");
    assert_eq!(ty("\"only\""), "\"only\"");
    assert_eq!(ty("\"a\\\"b\" | \"\""), "\"a\\\"b\" | \"\"");
}

#[test]
fn enum_with_a_default() {
    let p = param("--target: \"linux\" | \"macos\" | \"windows\" = os()");
    assert_eq!(show_type(p.ty.as_ref().unwrap()), "\"linux\" | \"macos\" | \"windows\"");
    assert_eq!(show(p.default.as_ref().unwrap()), "os()");
}

#[test]
fn choices() {
    assert_eq!(ty("choices(`git branch`)"), "choices(`git branch`)");
    assert_eq!(ty("choices([\"a\", \"b\"])"), "choices([\"a\", \"b\"])");
    assert_eq!(ty("choices(lines(branches) + extra)"), "choices((+ lines(branches) extra))");
}

#[test]
fn lists() {
    assert_eq!(ty("[string]"), "[string]");
    assert_eq!(ty("[path(file)]"), "[path(file)]");
    assert_eq!(ty("[int(1..9)]"), "[int(1..9)]");
    assert_eq!(ty("[\"a\" | \"b\"]"), "[\"a\" | \"b\"]");
    assert_eq!(ty("[ [string] ]"), "[[string]]");
    let src = "r(p: [string] = []):";
    let p = param("p: [string] = []");
    assert_eq!(text(src, p.ty.as_ref().unwrap().span), "[string]");
    assert_eq!(show(p.default.as_ref().unwrap()), "[]");
}

#[test]
fn type_spans() {
    let src = "r(p: int(1..16) = 2, q: choices(x), s: path(dir)):\n";
    let r = recipe(src);
    let spans: Vec<&str> = r.params.iter().map(|p| text(src, p.ty.as_ref().unwrap().span)).collect();
    assert_eq!(spans, ["int(1..16)", "choices(x)", "path(dir)"]);
}

// ---- parameter docs -------------------------------------------------------------------

#[test]
fn trailing_comment_documents_the_parameter() {
    let r = recipe(
        "test(\n    filter: string = \"\",   # Only run matching tests\n    --jobs -j: int,         #Threads\n    --plain,\n    --last                  # No comma here\n):\n",
    );
    let docs: Vec<Option<&str>> = r.params.iter().map(|p| p.doc.as_deref()).collect();
    assert_eq!(docs, [Some("Only run matching tests"), Some("Threads"), None, Some("No comma here")]);
}

#[test]
fn comment_lines_above_document_the_parameter() {
    let r = recipe(
        "test(\n    # Only run tests\n    # matching this\n    filter,\n\n    # Detached\n\n    # Threads\n    --jobs,\n    --plain,\n):\n",
    );
    let docs: Vec<Option<&str>> = r.params.iter().map(|p| p.doc.as_deref()).collect();
    assert_eq!(docs, [Some("Only run tests\nmatching this"), Some("Threads"), None]);
}

#[test]
fn lines_above_and_trailing_comment_combine() {
    let r = recipe("test(\n    # Above\n    filter,  # Trailing\n):\n");
    assert_eq!(r.params[0].doc.as_deref(), Some("Above\nTrailing"));
}

#[test]
fn trailing_comment_belongs_to_the_parameter_that_just_ended() {
    let r = recipe("test(a, b, # About b\n     c)  : # not a doc\n");
    let docs: Vec<Option<&str>> = r.params.iter().map(|p| p.doc.as_deref()).collect();
    assert_eq!(docs, [None, Some("About b"), None]);
}

#[test]
fn aligned_comment_lines_continue_a_trailing_comment() {
    let src = "deploy(
    env: string,      # Target environment;
                      # one of the configured ones
    # Number of instances
    --replicas: int,  # (at least one)
                      #
                      # More detail.
                    # Not aligned: belongs to the next parameter
    --dry-run,
):
";
    let r = recipe(src);
    let docs: Vec<Option<&str>> = r.params.iter().map(|p| p.doc.as_deref()).collect();
    assert_eq!(
        docs,
        [
            Some("Target environment;\none of the configured ones"),
            Some("Number of instances\n(at least one)\n\nMore detail."),
            Some("Not aligned: belongs to the next parameter"),
        ]
    );
}

#[test]
fn comment_after_the_opening_parenthesis_is_not_a_doc() {
    let r = recipe("test( # parameters follow\n    a,\n):\n");
    assert_eq!(r.params[0].doc, None);
}

#[test]
fn parameter_docs_with_crlf() {
    let r = recipe("test(\r\n    # Above\r\n    a,   # Trailing\r\n    b,   # B\r\n):\r\n    echo\r\n");
    let docs: Vec<Option<&str>> = r.params.iter().map(|p| p.doc.as_deref()).collect();
    assert_eq!(docs, [Some("Above\nTrailing"), Some("B")]);
}

// ---- dependencies ---------------------------------------------------------------------

#[test]
fn plain_dependencies() {
    let src = "check: build test db::migrate a::b::c  # all of it\n";
    let r = recipe(src);
    assert_eq!(r.deps.iter().map(show_dep).collect::<Vec<_>>(), ["build", "test", "db::migrate", "a::b::c"]);
    assert_eq!(
        r.deps.iter().map(|d| text(src, d.span)).collect::<Vec<_>>(),
        ["build", "test", "db::migrate", "a::b::c"]
    );
    assert_eq!(r.deps[2].target.iter().map(|t| text(src, t.span)).collect::<Vec<_>>(), ["db", "migrate"]);
    assert!(r.deps.iter().all(|d| d.args.is_empty()));
}

#[test]
fn dependencies_right_after_the_colon() {
    let r = recipe("check:build\n");
    assert_eq!(show_dep(&r.deps[0]), "build");
    let r = recipe("check(a):(build a)\n");
    assert_eq!(show_dep(&r.deps[0]), "build(a)");
}

#[test]
fn dependency_with_arguments() {
    let src = "deploy: (build --release) (push --tag version) (db::migrate \"prod\" --replicas=4 --dry-run)\n";
    let r = recipe(src);
    assert_eq!(
        r.deps.iter().map(show_dep).collect::<Vec<_>>(),
        ["build(--release)", "push(--tag version)", "db::migrate(\"prod\" --replicas=4 --dry-run)"]
    );
    assert_eq!(text(src, r.deps[0].span), "(build --release)");
    assert_eq!(text(src, r.deps[2].span), "(db::migrate \"prod\" --replicas=4 --dry-run)");
}

#[test]
fn option_values_attach_only_with_an_equals_sign() {
    let src = "a: (b --tag version --tag=version --n = 1)\n";
    let r = recipe(src);
    let args = &r.deps[0].args;
    assert_eq!(args.len(), 4);
    let DepArg::Option { name, value: None, span } = &args[0] else { panic!() };
    assert_eq!((name.node.as_str(), text(src, name.span), text(src, *span)), ("tag", "tag", "--tag"));
    let DepArg::Value(v) = &args[1] else { panic!() };
    assert_eq!(v.kind, ExprKind::Var("version".to_string()));
    let DepArg::Option { name, value: Some(v), span } = &args[2] else { panic!() };
    assert_eq!((name.node.as_str(), show(v), text(src, *span)), ("tag", "version".to_string(), "--tag=version"));
    let DepArg::Option { value: Some(v), span, .. } = &args[3] else { panic!() };
    assert_eq!((show(v), text(src, *span)), ("1".to_string(), "--n = 1"));
}

#[test]
fn dependency_arguments_are_expressions() {
    let r = recipe("a: (b x + \"-suffix\" [1, 2] -3 !flag `cmd` env(\"X\") (y) 'raw' 1.5 true)\n");
    assert_eq!(
        show_dep(&r.deps[0]),
        "b((+ x \"-suffix\") [1, 2] -3 (! flag) `cmd` env(\"X\") (paren y) \"raw\" 1.5 true)"
    );
}

#[test]
fn juxtaposed_name_and_parenthesis_are_two_arguments() {
    // `f(x)` is a call; `f (x)` is the variable `f` followed by `(x)`.
    let r = recipe("a: (b f(x) f (x) [g (y)])\n");
    assert_eq!(show_dep(&r.deps[0]), "b(f(x) f (paren x) [g(y)])");
}

#[test]
fn dependency_may_span_lines() {
    let r = recipe("a: (b\n      --release\n      \"x\"\n   ) c\n    echo\n");
    assert_eq!(r.deps.iter().map(show_dep).collect::<Vec<_>>(), ["b(--release \"x\")", "c"]);
    assert_eq!(show_body(&r.body), "echo");
}

#[test]
fn dependency_without_arguments_in_parentheses() {
    let r = recipe("a: (b)\n");
    assert_eq!(show_dep(&r.deps[0]), "b");
    assert!(r.deps[0].args.is_empty());
}
