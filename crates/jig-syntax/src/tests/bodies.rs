//! Recipe bodies.

use super::support::*;
use jig_model::ast::*;

fn body(src: &str) -> Body {
    recipe(src).body
}

#[test]
fn no_body() {
    let src = "check: build test\nnext:\n";
    let items = ok(src);
    let Item::Recipe(r) = &items[0] else { panic!() };
    assert!(r.body.is_empty());
    assert!(r.body.span.is_empty());
    // The empty span sits at the end of the header line.
    assert_eq!(r.body.span.start as usize, "check: build test".len());

    let b = body("check:   # comment\n");
    assert_eq!(b.span.start as usize, "check:".len());
    let b = body("check:\n\n\n");
    assert!(b.is_empty());
}

#[test]
fn single_line() {
    let src = "build:\n    cargo build\n";
    let b = body(src);
    assert_eq!(b.fragments.len(), 1);
    let Fragment::Text(t) = &b.fragments[0] else { panic!() };
    assert_eq!(t.node, "cargo build");
    assert_eq!(text(src, t.span), "cargo build");
    assert_eq!(text(src, b.span), "cargo build");
}

#[test]
fn lines_are_joined_without_a_final_newline() {
    let src = "build:\n  one\n  two\n  three\n";
    let b = body(src);
    assert_eq!(show_body(&b), "one\ntwo\nthree");
    assert_eq!(b.fragments.len(), 1, "adjacent text is merged");
    assert_eq!(text(src, b.span), "one\n  two\n  three");
}

#[test]
fn common_indentation_is_stripped_and_deeper_kept() {
    let b = body("build:\n    if true; then\n        echo yes\n      fi\n    done\n");
    assert_eq!(show_body(&b), "if true; then\n    echo yes\n  fi\ndone");
}

#[test]
fn tab_indentation() {
    let b = body("build:\n\tone\n\t\ttwo\n\t three\n");
    assert_eq!(show_body(&b), "one\n\ttwo\n three");
}

#[test]
fn mixed_indentation_must_match_the_first_line_exactly() {
    let b = body("build:\n \tone\n \t  two\n");
    assert_eq!(show_body(&b), "one\n  two");
}

#[test]
fn interior_blank_lines_are_kept_and_outer_ones_dropped() {
    let src = "build:\n\n    one\n\n   \n    two\n\n\t\n\nnext:\n";
    let items = ok(src);
    assert_eq!(items.len(), 2);
    let Item::Recipe(r) = &items[0] else { panic!() };
    assert_eq!(show_body(&r.body), "one\n\n\ntwo");
    assert_eq!(text(src, r.body.span), "one\n\n   \n    two");
}

#[test]
fn body_ends_at_the_first_line_in_column_one() {
    // A comment in column one ends the body, so the line after it is not part of it.
    let src = "a:\n    one\n# not in the body\n    two\n";
    let parsed = crate::parse(FILE, src);
    assert_eq!(parsed.file.items.len(), 1);
    assert_eq!(parsed.diagnostics.len(), 1);
    assert_eq!(parsed.diagnostics[0].message, "unexpected indentation");
    let Item::Recipe(a) = &parsed.file.items[0] else { panic!() };
    assert_eq!(show_body(&a.body), "one");
    let items = ok("a:\n    one\nb:\n    two\n\nc := 3\n");
    assert_eq!(items.len(), 3);
    let Item::Recipe(a) = &items[0] else { panic!() };
    let Item::Recipe(b) = &items[1] else { panic!() };
    assert_eq!((show_body(&a.body), show_body(&b.body)), ("one".to_string(), "two".to_string()));
}

#[test]
fn hash_is_not_a_comment_in_a_body() {
    let b = body("greet:\n    #!/usr/bin/env python3\n    # a python comment\n    print(\"hi\")  # trailing\n");
    assert_eq!(show_body(&b), "#!/usr/bin/env python3\n# a python comment\nprint(\"hi\")  # trailing");
}

#[test]
fn shell_syntax_is_left_alone() {
    let script = "echo \"$HOME\" ${x:-y} $(date) 'a' `b` { c; } | d && e || f > g < h; i \\\n      j } }} { $((1+2)) [ -n \"$k\" ] :=";
    let b = body(&format!("r:\n    {script}\n"));
    assert_eq!(show_body(&b), script.replace("\n      ", "\n  "));
}

#[test]
fn quoted_interpolation() {
    let src = "r:\n    echo {{filter}} done\n";
    let b = body(src);
    assert_eq!(b.fragments.len(), 3);
    let Fragment::Text(before) = &b.fragments[0] else { panic!() };
    let Fragment::Interpolation(i) = &b.fragments[1] else { panic!() };
    let Fragment::Text(after) = &b.fragments[2] else { panic!() };
    assert_eq!((before.node.as_str(), text(src, before.span)), ("echo ", "echo "));
    assert_eq!(text(src, i.span), "{{filter}}");
    let InterpKind::Quoted(e) = &i.kind else { panic!() };
    assert_eq!(e.kind, ExprKind::Var("filter".to_string()));
    assert_eq!(text(src, e.span), "filter");
    assert_eq!((after.node.as_str(), text(src, after.span)), (" done", " done"));
}

#[test]
fn raw_interpolation() {
    let src = "r:\n    echo {{{ flags + \"x\" }}}\n";
    let b = body(src);
    let Fragment::Interpolation(i) = &b.fragments[1] else { panic!() };
    assert_eq!(text(src, i.span), "{{{ flags + \"x\" }}}");
    let InterpKind::Raw(e) = &i.kind else { panic!() };
    assert_eq!(show(e), "(+ flags \"x\")");
}

#[test]
fn forwarded_option() {
    let src = "r(--dry-run):\n    deploy {{--dry-run}} {{ --dry-run }}\n";
    let b = recipe(src).body;
    let Fragment::Interpolation(i) = &b.fragments[1] else { panic!() };
    assert_eq!(text(src, i.span), "{{--dry-run}}");
    let InterpKind::Forward(name) = &i.kind else { panic!() };
    assert_eq!(name.node, "dry-run");
    assert_eq!(text(src, name.span), "dry-run");
    let Fragment::Interpolation(i) = &b.fragments[3] else { panic!() };
    assert_eq!(text(src, i.span), "{{ --dry-run }}");
    assert!(matches!(&i.kind, InterpKind::Forward(n) if n.node == "dry-run"));
}

#[test]
fn four_braces_are_a_literal_pair() {
    let src = "r:\n    echo {{{{ not interpolated }} {{{{{{{{ x {{{{{y}}\n";
    let b = body(src);
    assert_eq!(show_body(&b), "echo {{ not interpolated }} {{{{ x {{{y}}");
    assert_eq!(b.fragments.len(), 1);
    let Fragment::Text(t) = &b.fragments[0] else { panic!() };
    assert_eq!(text(src, t.span), "echo {{{{ not interpolated }} {{{{{{{{ x {{{{{y}}");
}

#[test]
fn several_interpolations_on_a_line() {
    let b = body("r:\n    {{a}}{{b}} {{{c}}}{{--d}}\n");
    assert_eq!(show_body(&b), "<a><b> <raw c><--d>");
    assert_eq!(b.fragments.len(), 5);
}

#[test]
fn text_between_interpolations_spans_lines() {
    let src = "r:\n    one {{a}} two\n      three\n\n    {{b}}\n    four\n";
    let b = body(src);
    assert_eq!(show_body(&b), "one <a> two\n  three\n\n<b>\nfour");
    assert_eq!(b.fragments.len(), 5);
    let Fragment::Text(t) = &b.fragments[2] else { panic!() };
    assert_eq!(t.node, " two\n  three\n\n");
    // The span covers the source the text came from, stripped indentation included.
    assert_eq!(text(src, t.span), " two\n      three\n\n    ");
    let Fragment::Text(t) = &b.fragments[4] else { panic!() };
    assert_eq!(t.node, "\nfour");
    assert_eq!(text(src, t.span), "\n    four");
}

#[test]
fn expressions_in_interpolations() {
    let b =
        body("r:\n    echo {{ if a == \"x\" { \"b\" } else { \"c\" }}} {{ f(\"}}\", [1, 2]) / 'p' }} {{{ `cmd` }}}\n");
    assert_eq!(show_body(&b), "echo <(if (== a \"x\") \"b\" \"c\")> <(/ f(\"}}\", [1, 2]) \"p\")> <raw `cmd`>");
    let b = body("r:\n    echo {{{ if a { \"b\" } else { \"c\" }}}}\n");
    assert_eq!(show_body(&b), "echo <raw (if a \"b\" \"c\")>");
}

#[test]
fn closing_braces_alone_are_text() {
    let b = body("r:\n    echo }} {{a}}} }}}\n");
    assert_eq!(show_body(&b), "echo }} <a>} }}}");
}

#[test]
fn crlf_bodies() {
    let src = "r:\r\n    one {{a}}\r\n\r\n      two\r\n\r\nnext:\r\n    three\r\n";
    let items = ok(src);
    let Item::Recipe(r) = &items[0] else { panic!() };
    assert_eq!(show_body(&r.body), "one <a>\n\n  two");
    assert_eq!(text(src, r.body.span), "one {{a}}\r\n\r\n      two");
    let Fragment::Interpolation(i) = &r.body.fragments[1] else { panic!() };
    assert_eq!(text(src, i.span), "{{a}}");
    let Fragment::Text(t) = &r.body.fragments[2] else { panic!() };
    assert_eq!(t.node, "\n\n  two");
    let Item::Recipe(next) = &items[1] else { panic!() };
    assert_eq!(show_body(&next.body), "three");
}

#[test]
fn body_at_the_end_of_the_file_without_a_newline() {
    let src = "r:\n    echo {{a}}";
    let b = body(src);
    assert_eq!(show_body(&b), "echo <a>");
    assert_eq!(text(src, b.span), "echo {{a}}");
}

#[test]
fn unicode_in_bodies() {
    let src = "r:\n    echo \"ünïcödé ✓\" {{ \"ü\" }} — done\n";
    let b = body(src);
    assert_eq!(show_body(&b), "echo \"ünïcödé ✓\" <\"ü\"> — done");
    let Fragment::Interpolation(i) = &b.fragments[1] else { panic!() };
    assert_eq!(text(src, i.span), "{{ \"ü\" }}");
}

#[test]
fn whitespace_only_lines_do_not_set_the_indentation() {
    let b = body("r:\n  \n        \n    one\n  \n    two\n");
    assert_eq!(show_body(&b), "one\n\ntwo");
}
