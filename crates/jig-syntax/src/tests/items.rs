//! Settings, variables, aliases, modules, imports, doc comments and attributes.

use super::support::*;
use jig_model::ast::*;

#[test]
fn empty_and_comment_only_files() {
    assert!(ok("").is_empty());
    assert!(ok("\n\n").is_empty());
    assert!(ok("# just a comment").is_empty());
    assert!(ok("# a\n\n   \n\t\n# b\n").is_empty());
    assert!(ok("   # an indented comment\n").is_empty());
}

#[test]
fn setting_without_value() {
    let src = "set dotenv\n";
    let Item::Setting(s) = one(src) else { panic!() };
    assert_eq!(s.name.node, "dotenv");
    assert_eq!(text(src, s.name.span), "dotenv");
    assert!(s.value.is_none());
    assert_eq!(text(src, s.span), "set dotenv");
}

#[test]
fn setting_with_value() {
    let src = "set shell := [\"bash\", \"-euo\", \"pipefail\", \"-c\"]  # the shell\n";
    let Item::Setting(s) = one(src) else { panic!() };
    assert_eq!(s.name.node, "shell");
    assert_eq!(show(s.value.as_ref().unwrap()), r#"["bash", "-euo", "pipefail", "-c"]"#);
    assert_eq!(text(src, s.span), r#"set shell := ["bash", "-euo", "pipefail", "-c"]"#);
}

#[test]
fn setting_named_like_a_keyword() {
    let Item::Setting(s) = one("set export") else { panic!() };
    assert_eq!(s.name.node, "export");
    let Item::Setting(s) = one("set export := true") else { panic!() };
    assert_eq!(show(s.value.as_ref().unwrap()), "true");
}

#[test]
fn plain_variable() {
    let src = "version := `git describe`\n";
    let v = variable(src);
    assert_eq!(v.name.node, "version");
    assert!(!v.export);
    assert_eq!(v.doc, None);
    assert_eq!(show(&v.value), "`git describe`");
    assert_eq!(text(src, v.span), "version := `git describe`");
    assert_eq!(text(src, v.value.span), "`git describe`");
}

#[test]
fn exported_variable() {
    let src = "# The app\nexport APP_NAME := \"demo\"";
    let v = variable(src);
    assert!(v.export);
    assert_eq!(v.name.node, "APP_NAME");
    assert_eq!(v.doc.as_deref(), Some("The app"));
    assert_eq!(text(src, v.span), "export APP_NAME := \"demo\"");
}

#[test]
fn keywords_are_ordinary_names_elsewhere() {
    // A keyword is only a keyword when a name follows it.
    for name in ["set", "mod", "import", "alias", "export", "if", "else"] {
        let v = variable(&format!("{name} := 1\n"));
        assert_eq!(v.name.node, name);
        let r = recipe(&format!("{name}:\n"));
        assert_eq!(r.name.node, name);
        let r = recipe(&format!("{name}(a):\n"));
        assert_eq!(r.name.node, name);
    }
}

#[test]
fn kebab_case_names() {
    let v = variable("out-dir_2 := 1");
    assert_eq!(v.name.node, "out-dir_2");
    let v = variable("_private := a-b");
    assert_eq!(show(&v.value), "a-b");
}

#[test]
fn alias() {
    let src = "alias b := build\n";
    let Item::Alias(a) = one(src) else { panic!() };
    assert_eq!(a.name.node, "b");
    assert_eq!(a.target.node, "build");
    assert_eq!(text(src, a.target.span), "build");
    assert!(a.attributes.is_empty());
    assert_eq!(text(src, a.span), "alias b := build");
}

#[test]
fn alias_with_attribute() {
    let Item::Alias(a) = one("[private]\nalias b := build\n") else { panic!() };
    assert_eq!(a.attributes.len(), 1);
    assert_eq!(a.attributes[0].name.node, "private");
}

#[test]
fn module() {
    let src = "# Database tasks\nmod db\n";
    let Item::Module(m) = one(src) else { panic!() };
    assert_eq!(m.name.node, "db");
    assert_eq!(m.doc.as_deref(), Some("Database tasks"));
    assert!(m.path.is_none());
    assert!(m.attributes.is_empty());
    assert_eq!(text(src, m.span), "mod db");
}

#[test]
fn module_with_path_and_attributes() {
    let src = "# Images\n[group(\"deploy\")]\n[private]\nmod docker \"containers.jig\"\n";
    let Item::Module(m) = one(src) else { panic!() };
    assert_eq!(m.name.node, "docker");
    assert_eq!(m.doc.as_deref(), Some("Images"));
    let path = m.path.unwrap();
    assert_eq!(path.node, "containers.jig");
    assert_eq!(text(src, path.span), "\"containers.jig\"");
    assert_eq!(m.attributes.iter().map(|a| a.name.node.as_str()).collect::<Vec<_>>(), ["group", "private"]);
    assert_eq!(text(src, m.span), "mod docker \"containers.jig\"");
}

#[test]
fn module_path_may_be_single_quoted() {
    let Item::Module(m) = one("mod docker 'a/b.jig'") else { panic!() };
    assert_eq!(m.path.unwrap().node, "a/b.jig");
}

#[test]
fn import() {
    let src = "import \"common.jig\"\nimport 'other.jig'\n";
    let items = ok(src);
    let Item::Import(i) = &items[0] else { panic!() };
    assert_eq!(i.path.node, "common.jig");
    assert_eq!(text(src, i.path.span), "\"common.jig\"");
    assert_eq!(text(src, i.span), "import \"common.jig\"");
    let Item::Import(i) = &items[1] else { panic!() };
    assert_eq!(i.path.node, "other.jig");
}

#[test]
fn items_keep_source_order() {
    let items = ok("a := 1\nset x\nb:\nmod c\nalias d := b\nimport \"e\"\n");
    let kinds: Vec<&str> = items
        .iter()
        .map(|i| match i {
            Item::Setting(_) => "setting",
            Item::Variable(_) => "variable",
            Item::Alias(_) => "alias",
            Item::Module(_) => "module",
            Item::Import(_) => "import",
            Item::Recipe(_) => "recipe",
        })
        .collect();
    assert_eq!(kinds, ["variable", "setting", "recipe", "module", "alias", "import"]);
}

// ---- doc comments ---------------------------------------------------------------

#[test]
fn doc_comment_lines_are_joined() {
    let r = recipe("# Run the tests\n#\n# Tests run in parallel.\n#   Indented detail.\ntest:\n");
    assert_eq!(r.doc.as_deref(), Some("Run the tests\n\nTests run in parallel.\n  Indented detail."));
}

#[test]
fn doc_comment_strips_the_hash_and_one_space() {
    assert_eq!(recipe("#No space\nx:\n").doc.as_deref(), Some("No space"));
    assert_eq!(recipe("#  Two spaces\nx:\n").doc.as_deref(), Some(" Two spaces"));
    assert_eq!(recipe("## Double hash   \nx:\n").doc.as_deref(), Some("# Double hash"));
}

#[test]
fn comment_separated_by_a_blank_line_is_not_a_doc() {
    assert_eq!(recipe("# Not a doc\n\ntest:\n").doc, None);
    assert_eq!(recipe("# Not a doc\n   \ntest:\n").doc, None);
    assert_eq!(recipe("# Not a doc\n\n# The doc\ntest:\n").doc.as_deref(), Some("The doc"));
}

#[test]
fn empty_doc_comment_is_no_doc() {
    assert_eq!(recipe("#\ntest:\n").doc, None);
    assert_eq!(recipe("#\n# Real\n#\ntest:\n").doc.as_deref(), Some("Real"));
}

#[test]
fn doc_comment_goes_above_the_attributes() {
    let r = recipe("# Deploy it\n[group(\"deploy\")]\n[confirm]\ndeploy:\n");
    assert_eq!(r.doc.as_deref(), Some("Deploy it"));
    assert_eq!(r.attributes.len(), 2);
}

#[test]
fn comment_between_attributes_and_item_is_a_fallback_doc() {
    let r = recipe("[private]\n# Internal\nsetup:\n");
    assert_eq!(r.doc.as_deref(), Some("Internal"));
    // ... but a comment above the attributes wins.
    let r = recipe("# Above\n[private]\n# Between\nsetup:\n");
    assert_eq!(r.doc.as_deref(), Some("Above"));
}

#[test]
fn trailing_comment_on_the_previous_item_is_not_a_doc() {
    let items = ok("a := 1 # about a\nb := 2\n");
    let Item::Variable(b) = &items[1] else { panic!() };
    assert_eq!(b.doc, None);
}

#[test]
fn shebang_on_the_first_line_is_not_a_doc() {
    assert_eq!(recipe("#!/usr/bin/env jig\nbuild:\n").doc, None);
    assert_eq!(recipe("#!/usr/bin/env jig\n# Build\nbuild:\n").doc.as_deref(), Some("Build"));
}

#[test]
fn every_documentable_item_gets_its_doc() {
    let items = ok("# v\nv := 1\n# m\nmod m\n# r\nr:\n# ignored\nset s\n# ignored\nalias a := r\n");
    let Item::Variable(v) = &items[0] else { panic!() };
    let Item::Module(m) = &items[1] else { panic!() };
    let Item::Recipe(r) = &items[2] else { panic!() };
    assert_eq!((v.doc.as_deref(), m.doc.as_deref(), r.doc.as_deref()), (Some("v"), Some("m"), Some("r")));
    assert_eq!(items.len(), 5);
}

// ---- attributes -------------------------------------------------------------------

#[test]
fn bare_attribute() {
    let src = "[private]\nsetup:\n";
    let r = recipe(src);
    assert_eq!(r.attributes.len(), 1);
    let a = &r.attributes[0];
    assert_eq!(a.name.node, "private");
    assert!(a.args.is_empty());
    assert_eq!(text(src, a.span), "private");
}

#[test]
fn attribute_with_arguments() {
    let src = "[example(\"jig test --nocapture\", \"Show output\")]\ntest:\n";
    let r = recipe(src);
    let a = &r.attributes[0];
    assert_eq!(a.name.node, "example");
    assert_eq!(a.args.iter().map(show).collect::<Vec<_>>(), [r#""jig test --nocapture""#, r#""Show output""#]);
    assert_eq!(text(src, a.span), r#"example("jig test --nocapture", "Show output")"#);
}

#[test]
fn several_attributes_in_one_group() {
    let src = "[private, group(\"x\"), no-cd,]\nsetup:\n";
    let r = recipe(src);
    assert_eq!(
        r.attributes.iter().map(|a| text(src, a.span)).collect::<Vec<_>>(),
        ["private", "group(\"x\")", "no-cd"]
    );
}

#[test]
fn attributes_over_several_lines() {
    let src = "[group(\"deploy\")]\n\n# a stray comment\n[confirm(\"Deploy {{version}} to {{env}}?\")]\n[example(\n    \"jig deploy prod\",\n)]\ndeploy:\n";
    let r = recipe(src);
    assert_eq!(r.attributes.iter().map(|a| a.name.node.as_str()).collect::<Vec<_>>(), ["group", "confirm", "example"]);
    assert_eq!(show(&r.attributes[1].args[0]), "\"Deploy <version> to <env>?\"");
    assert_eq!(show(&r.attributes[2].args[0]), "\"jig deploy prod\"");
}

#[test]
fn attribute_on_the_same_line_as_the_item() {
    let r = recipe("[private] setup:\n    echo hi\n");
    assert_eq!(r.attributes[0].name.node, "private");
    assert_eq!(show_body(&r.body), "echo hi");
}

#[test]
fn attribute_with_empty_argument_list() {
    let r = recipe("[confirm()]\nclean:\n");
    assert!(r.attributes[0].args.is_empty());
}

// ---- line endings and other lexical matters -------------------------------------------

#[test]
fn crlf_line_endings() {
    let src = "# Doc\r\nx := 1\r\n\r\nset shell := [\r\n  \"sh\",\r\n]\r\nmod db\r\n";
    let items = ok(src);
    assert_eq!(items.len(), 3);
    let Item::Variable(v) = &items[0] else { panic!() };
    assert_eq!(v.doc.as_deref(), Some("Doc"));
    assert_eq!(text(src, v.span), "x := 1");
    let Item::Setting(s) = &items[1] else { panic!() };
    assert_eq!(text(src, s.span), "set shell := [\r\n  \"sh\",\r\n]");
    let Item::Module(m) = &items[2] else { panic!() };
    assert_eq!(text(src, m.span), "mod db");
}

#[test]
fn byte_order_mark_is_skipped() {
    let src = "\u{feff}x := 1\n";
    let v = variable(src);
    assert_eq!(text(src, v.span), "x := 1");
    assert_eq!(v.span.start, 3);
}

#[test]
fn no_trailing_newline() {
    assert_eq!(ok("x := 1").len(), 1);
    assert_eq!(ok("set dotenv").len(), 1);
    assert_eq!(ok("mod db").len(), 1);
    assert_eq!(ok("build:").len(), 1);
    assert_eq!(ok("build: dep").len(), 1);
    assert_eq!(ok("build:\n    echo").len(), 1);
    assert_eq!(ok("alias b := build # c").len(), 1);
}

#[test]
fn spans_carry_the_file_id() {
    let parsed = crate::parse(jig_model::FileId(3), "x := 1\n?\n");
    assert_eq!(parsed.file.file, jig_model::FileId(3));
    let Item::Variable(v) = &parsed.file.items[0] else { panic!() };
    assert_eq!(v.span.file, jig_model::FileId(3));
    assert_eq!(v.value.span.file, jig_model::FileId(3));
    assert_eq!(parsed.diagnostics[0].primary_span().unwrap().file, jig_model::FileId(3));
}
