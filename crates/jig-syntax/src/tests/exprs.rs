//! Expressions, strings and backticks.

use super::support::*;
use jig_model::ast::*;

#[test]
fn literals() {
    assert_eq!(expr("42").kind, ExprKind::Int(42));
    assert_eq!(expr("-7").kind, ExprKind::Int(-7));
    assert_eq!(expr("1.5").kind, ExprKind::Float(1.5));
    assert_eq!(expr("-0.25").kind, ExprKind::Float(-0.25));
    assert_eq!(expr("true").kind, ExprKind::Bool(true));
    assert_eq!(expr("false").kind, ExprKind::Bool(false));
    assert_eq!(expr("-9223372036854775808").kind, ExprKind::Int(i64::MIN));
    assert_eq!(expr("9223372036854775807").kind, ExprKind::Int(i64::MAX));
}

#[test]
fn variables_and_calls() {
    assert_eq!(expr("out-dir").kind, ExprKind::Var("out-dir".to_string()));
    assert_eq!(show(&expr("os()")), "os()");
    assert_eq!(show(&expr("env(\"HOME\", default)")), "env(\"HOME\", default)");
    assert_eq!(show(&expr("join(a, b, c,)")), "join(a, b, c)");
    assert_eq!(show(&expr("trim(lowercase(x))")), "trim(lowercase(x))");
    let src = "x := env(\"A\")\n";
    let v = variable(src);
    let ExprKind::Call { name, args } = &v.value.kind else { panic!() };
    assert_eq!(text(src, name.span), "env");
    assert_eq!(text(src, args[0].span), "\"A\"");
    assert_eq!(text(src, v.value.span), "env(\"A\")");
}

#[test]
fn a_space_before_the_parenthesis_is_still_a_call() {
    assert_eq!(show(&expr("env (\"X\")")), "env(\"X\")");
}

#[test]
fn lists() {
    assert_eq!(show(&expr("[]")), "[]");
    assert_eq!(show(&expr("[1]")), "[1]");
    assert_eq!(show(&expr("[1, \"a\", x, [true]]")), "[1, \"a\", x, [true]]");
    assert_eq!(show(&expr("[1, 2,]")), "[1, 2]");
    assert_eq!(show(&expr("[\n  1,\n  2  # two\n]")), "[1, 2]");
}

#[test]
fn parentheses_are_kept() {
    assert_eq!(show(&expr("(a)")), "(paren a)");
    assert_eq!(show(&expr("(a + b) / c")), "(/ (paren (+ a b)) c)");
    let src = "x := ( a )\n";
    assert_eq!(text(src, variable(src).value.span), "( a )");
}

#[test]
fn additive_operators_are_left_associative() {
    assert_eq!(show(&expr("a + b + c")), "(+ (+ a b) c)");
    assert_eq!(show(&expr("a / b / c")), "(/ (/ a b) c)");
    assert_eq!(show(&expr("a + b / c + d")), "(+ (/ (+ a b) c) d)");
    assert_eq!(show(&expr("\"out\" / os()")), "(/ \"out\" os())");
}

#[test]
fn precedence() {
    assert_eq!(show(&expr("a || b && c")), "(|| a (&& b c))");
    assert_eq!(show(&expr("a && b || c && d")), "(|| (&& a b) (&& c d))");
    assert_eq!(show(&expr("a == b && c != d")), "(&& (== a b) (!= c d))");
    assert_eq!(show(&expr("a + b == c / d")), "(== (+ a b) (/ c d))");
    assert_eq!(show(&expr("!a && b")), "(&& (! a) b)");
    assert_eq!(show(&expr("!a == b")), "(== (! a) b)");
    assert_eq!(show(&expr("!!a")), "(! (! a))");
    assert_eq!(show(&expr("!f(x) + y")), "(+ (! f(x)) y)");
    assert_eq!(show(&expr("a || b || c")), "(|| (|| a b) c)");
    assert_eq!(show(&expr("a && b && c")), "(&& (&& a b) c)");
}

#[test]
fn binary_spans_cover_both_operands() {
    let src = "x := a + (b / c)\n";
    let v = variable(src);
    assert_eq!(text(src, v.value.span), "a + (b / c)");
    let ExprKind::Binary { lhs, rhs, op } = &v.value.kind else { panic!() };
    assert_eq!(*op, BinaryOp::Add);
    assert_eq!(text(src, lhs.span), "a");
    assert_eq!(text(src, rhs.span), "(b / c)");
    let src = "x := !done\n";
    assert_eq!(text(src, variable(src).value.span), "!done");
}

#[test]
fn if_expressions() {
    assert_eq!(show(&expr("if a { 1 } else { 2 }")), "(if a 1 2)");
    assert_eq!(show(&expr("if a == b { \"x\" } else { \"y\" }")), "(if (== a b) \"x\" \"y\")");
    assert_eq!(show(&expr("if a { 1 } else if b { 2 } else { 3 }")), "(if a 1 (if b 2 3))");
    assert_eq!(show(&expr("if a { 1 } else if b { 2 } else if c { 3 } else { 4 }")), "(if a 1 (if b 2 (if c 3 4)))");
    assert_eq!(show(&expr("if a { if b { 1 } else { 2 } } else { 3 }")), "(if a (if b 1 2) 3)");
    assert_eq!(show(&expr("1 + if a { 1 } else { 2 }")), "(+ 1 (if a 1 2))");
    let src = "x := if a { 1 } else { 2 }\n";
    assert_eq!(text(src, variable(src).value.span), "if a { 1 } else { 2 }");
}

#[test]
fn if_expression_over_several_lines() {
    let src = "x := if os() == \"linux\" {\n    \"a\"\n} else if b {\n    \"b\"\n} else {\n    \"c\"\n}\ny := 1\n";
    let items = ok(src);
    assert_eq!(items.len(), 2);
    let Item::Variable(x) = &items[0] else { panic!() };
    assert_eq!(show(&x.value), "(if (== os() \"linux\") \"a\" (if b \"b\" \"c\"))");
}

#[test]
fn else_may_start_a_line() {
    let items = ok("x := if a {\n    1\n}\nelse {\n    2\n}\ny := 1\n");
    assert_eq!(items.len(), 2);
    let Item::Variable(x) = &items[0] else { panic!() };
    assert_eq!(show(&x.value), "(if a 1 2)");
}

#[test]
fn newlines_are_insignificant_inside_brackets() {
    assert_eq!(show(&expr("(\n  a\n  +\n  b\n)")), "(paren (+ a b))");
    assert_eq!(show(&expr("f(\n  a,\n\n  b\n)")), "f(a, b)");
    assert_eq!(show(&expr("[ # start\n  a, # first\n  # second\n  b\n]")), "[a, b]");
}

// ---- strings ----------------------------------------------------------------------

#[test]
fn plain_strings_are_one_literal_part() {
    assert_eq!(expr("\"hello\"").kind, ExprKind::Str(vec![StrPart::Lit("hello".to_string())]));
    assert_eq!(expr("\"\"").kind, ExprKind::Str(vec![StrPart::Lit(String::new())]));
    assert_eq!(expr("''").kind, ExprKind::Str(vec![StrPart::Lit(String::new())]));
    assert_eq!(expr("'hello'").kind, ExprKind::Str(vec![StrPart::Lit("hello".to_string())]));
    assert_eq!(expr("``").kind, ExprKind::Backtick(vec![StrPart::Lit(String::new())]));
}

#[test]
fn escapes_in_double_quoted_strings() {
    let e = expr(r#""a\n\t\r\\\"b\{{c}} 'q' `r`""#);
    assert_eq!(e.kind, ExprKind::Str(vec![StrPart::Lit("a\n\t\r\\\"b{{c}} 'q' `r`".to_string())]));
}

#[test]
fn lone_braces_are_literal() {
    assert_eq!(expr(r#""{a} } }} { ${b}""#).kind, ExprKind::Str(vec![StrPart::Lit("{a} } }} { ${b}".to_string())]));
}

#[test]
fn single_quoted_strings_are_raw() {
    let e = expr(r#"'a\n {{b}} "c" \'"#);
    assert_eq!(e.kind, ExprKind::Str(vec![StrPart::Lit(r#"a\n {{b}} "c" \"#.to_string())]));
}

#[test]
fn interpolation_in_strings() {
    let e = expr("\"Deploy {{version}} to {{ env }}?\"");
    assert_eq!(
        e.kind,
        ExprKind::Str(vec![
            StrPart::Lit("Deploy ".to_string()),
            StrPart::Interp(Expr {
                kind: ExprKind::Var("version".to_string()),
                span: jig_model::Span::new(FILE, 15, 22)
            }),
            StrPart::Lit(" to ".to_string()),
            StrPart::Interp(Expr { kind: ExprKind::Var("env".to_string()), span: jig_model::Span::new(FILE, 31, 34) }),
            StrPart::Lit("?".to_string()),
        ])
    );
    assert_eq!(show(&expr("\"{{a}}\"")), "\"<a>\"");
    assert_eq!(show(&expr("\"{{a}}{{b}}\"")), "\"<a><b>\"");
    assert_eq!(show(&expr("\"x{{ a + f(b) }}y\"")), "\"x<(+ a f(b))>y\"");
}

#[test]
fn nested_strings_in_interpolations() {
    assert_eq!(show(&expr(r#""a {{ "b {{ c }} d" }} e""#)), r#""a <"b <c> d"> e""#);
    assert_eq!(show(&expr(r#""{{ "}}" }}""#)), r#""<"}}">""#);
    assert_eq!(show(&expr(r#""{{ '}}' + `}}` }}""#)), r#""<(+ "}}" `}}`)>""#);
}

#[test]
fn if_inside_an_interpolation() {
    assert_eq!(show(&expr(r#""{{ if a { "b" } else { "c" } }}""#)), r#""<(if a "b" "c")>""#);
    assert_eq!(show(&expr(r#""{{if a {"b"} else {"c"}}}""#)), r#""<(if a "b" "c")>""#);
}

#[test]
fn strings_may_span_lines() {
    let src = "x := \"one\n  two\n\"\ny := 'three\nfour'\n";
    let items = ok(src);
    let Item::Variable(x) = &items[0] else { panic!() };
    assert_eq!(x.value.kind, ExprKind::Str(vec![StrPart::Lit("one\n  two\n".to_string())]));
    assert_eq!(text(src, x.value.span), "\"one\n  two\n\"");
    let Item::Variable(y) = &items[1] else { panic!() };
    assert_eq!(y.value.kind, ExprKind::Str(vec![StrPart::Lit("three\nfour".to_string())]));
}

#[test]
fn crlf_in_strings_becomes_lf() {
    let src = "x := \"a\r\nb\"\r\ny := 'c\r\nd'\r\nz := `e\r\nf`\r\n";
    let items = ok(src);
    let values: Vec<String> = items
        .iter()
        .map(|i| match i {
            Item::Variable(v) => show(&v.value),
            _ => panic!(),
        })
        .collect();
    assert_eq!(values, ["\"a\\nb\"", "\"c\\nd\"", "`e\\nf`"]);
    let Item::Variable(x) = &items[0] else { panic!() };
    assert_eq!(text(src, x.value.span), "\"a\r\nb\"");
}

#[test]
fn string_spans_include_the_quotes() {
    let src = "x := \"a{{b}}c\" + 'd'\n";
    let v = variable(src);
    let ExprKind::Binary { lhs, rhs, .. } = &v.value.kind else { panic!() };
    assert_eq!(text(src, lhs.span), "\"a{{b}}c\"");
    assert_eq!(text(src, rhs.span), "'d'");
    let ExprKind::Str(parts) = &lhs.kind else { panic!() };
    let StrPart::Interp(b) = &parts[1] else { panic!() };
    assert_eq!(text(src, b.span), "b");
}

#[test]
fn comment_characters_inside_strings() {
    assert_eq!(show(&expr("\"a # b\" # c")), "\"a # b\"");
    assert_eq!(show(&expr("'a # b'")), "\"a # b\"");
    assert_eq!(show(&expr("`echo # b`")), "`echo # b`");
}

// ---- backticks ----------------------------------------------------------------------

#[test]
fn backticks_are_raw_apart_from_interpolation() {
    let e = expr(r"`printf 'main\ndevelop\n' \\ \{ \`");
    assert_eq!(e.kind, ExprKind::Backtick(vec![StrPart::Lit(r"printf 'main\ndevelop\n' \\ \{ \".to_string())]));
    assert_eq!(show(&expr("`git log {{branch}} \"$x\"`")), "`git log <branch> \"$x\"`");
    assert_eq!(show(&expr("`a {{{{ b }} ${c}`")), "`a {{ b }} ${c}`");
}

#[test]
fn backtick_spans() {
    let src = "x := `echo {{ a }}`\n";
    let v = variable(src);
    assert_eq!(text(src, v.value.span), "`echo {{ a }}`");
    let ExprKind::Backtick(parts) = &v.value.kind else { panic!() };
    let StrPart::Interp(a) = &parts[1] else { panic!() };
    assert_eq!(text(src, a.span), "a");
}

#[test]
fn unicode_text() {
    let src = "x := \"héllo {{ wörld }} ✓\"\n";
    // `wörld` is not an identifier, but the text around an interpolation may be anything.
    assert_eq!(crate::parse(FILE, src).diagnostics.len(), 1);
    let src = "x := \"héllo {{ world }} ✓\" + 'ünï' + `ëcho`\n";
    let v = variable(src);
    assert_eq!(show(&v.value), "(+ (+ \"héllo <world> ✓\" \"ünï\") `ëcho`)");
    assert_eq!(text(src, v.value.span), "\"héllo {{ world }} ✓\" + 'ünï' + `ëcho`");
}
