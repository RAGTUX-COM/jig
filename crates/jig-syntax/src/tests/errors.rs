//! Every diagnostic the parser emits: message, primary span and help.

use super::support::*;
use crate::parse;
use jig_model::Severity;

// ---- habits from `just` ---------------------------------------------------------------

#[test]
fn just_style_parameters() {
    check(
        "build target:\n    echo hi\n",
        "recipe parameters must be in parentheses",
        "target",
        Some("write `build(target):`"),
    );
    let src = "build target mode=\"debug\" +args:\n    echo hi\n";
    let d = check(
        src,
        "recipe parameters must be in parentheses",
        "target mode=\"debug\" +args",
        Some("write `build(target, mode = \"debug\", args: [string]):`"),
    );
    assert_eq!(label(src, &d, 0).1, "parameters without parentheses");
    check(
        "build $x *rest:\n",
        "recipe parameters must be in parentheses",
        "$x *rest",
        Some("write `build(x, rest: [string]):`"),
    );
    check(
        "test +files='a b':\n",
        "recipe parameters must be in parentheses",
        "+files='a b'",
        Some("write `test(files: [string] = ['a b']):`"),
    );
}

#[test]
fn equals_instead_of_colon_equals() {
    for (src, lhs_len) in
        [("x = 1\n", 2), ("set shell = [\"bash\"]\n", 10), ("alias b = build\n", 8), ("export X = 1\n", 9)]
    {
        let d = check(src, "expected `:=`, found `=`", "=", Some("replace `=` with `:=`"));
        assert_eq!(d.primary_span().unwrap().start, lhs_len);
        assert_eq!(label(src, &d, 0).1, "assignment is written `:=`");
    }
}

#[test]
fn colon_equals_in_a_parameter_default() {
    let src = "build(target := \"x\"):\n";
    let d = check(src, "expected `=`, found `:=`", ":=", Some("replace `:=` with `=`"));
    assert_eq!(label(src, &d, 0).1, "a parameter default is written `=`");
    check("build(--jobs: int := 4):\n", "expected `=`, found `:=`", ":=", Some("replace `:=` with `=`"));
}

#[test]
fn missing_colon_after_the_signature() {
    let src = "build(a)\n    echo hi\n";
    let d = check(src, "missing `:` after the signature of recipe `build`", "", Some("write `build(a):`"));
    assert_eq!(d.primary_span().unwrap().start as usize, "build(a)".len());
    assert_eq!(label(src, &d, 0).1, "expected `:` here");

    check(
        "build(\n    a,\n)\n    echo hi\n",
        "missing `:` after the signature of recipe `build`",
        "",
        Some("add `:` after the closing `)`"),
    );
    check("build(a)", "missing `:` after the signature of recipe `build`", "", Some("write `build(a):`"));
    check(
        "build(a) dep\n",
        "expected `:`, found `dep`",
        "dep",
        Some("dependencies come after the `:` that ends the signature"),
    );
    check(
        "build() {\n",
        "expected `:`, found `{`",
        "{",
        Some("the body of a recipe is the indented lines after `:`, not a `{ }` block"),
    );
    check(
        "build(a) := 1\n",
        "expected `:`, found `:=`",
        ":=",
        Some("`build(...)` declares a recipe; a variable is written `build := value`"),
    );
}

#[test]
fn name_alone_on_a_line() {
    check(
        "build\n    echo hi\n",
        "expected `:=`, `(` or `:` after `build`, found end of line",
        "",
        Some("to define a recipe, write `build:`"),
    );
    check("build\n", "expected `:=`, `(` or `:` after `build`, found end of line", "", None);
    check("build", "expected `:=`, `(` or `:` after `build`, found end of file", "", None);
}

#[test]
fn keyword_alone_on_a_line() {
    check("set\n", "expected a setting name after `set`, found end of line", "", Some("write `set name := value`"));
    check("mod\n", "expected a module name after `mod`, found end of line", "", Some("write `mod name`"));
    check("import", "expected a path string after `import`, found end of file", "", Some("write `import \"path\"`"));
    check(
        "alias\n",
        "expected an alias name after `alias`, found end of line",
        "",
        Some("write `alias name := recipe`"),
    );
    check(
        "export\n",
        "expected a variable name after `export`, found end of line",
        "",
        Some("write `export name := value`"),
    );
}

#[test]
fn misspelled_keywords() {
    check("modul db\n", "expected `:=`, `(` or `:` after `modul`, found `db`", "db", Some("did you mean `mod`?"));
    check(
        "exprot X := 1\n",
        "expected `:=`, `(` or `:` after `exprot`, found `X`",
        "X",
        Some("did you mean `export`?"),
    );
    check(
        "sett dotenv\n",
        "expected `:=`, `(` or `:` after `sett`, found `dotenv`",
        "dotenv",
        Some("did you mean `set`?"),
    );
    check(
        "alais b := build\n",
        "expected `:=`, `(` or `:` after `alais`, found `b`",
        "b",
        Some("did you mean `alias`?"),
    );
    check(
        "let x := 1\n",
        "expected `:=`, `(` or `:` after `let`, found `x`",
        "x",
        Some("a variable needs no keyword: `x := value`"),
    );
    check("frobnicate x\n", "expected `:=`, `(` or `:` after `frobnicate`, found `x`", "x", None);
}

#[test]
fn unindented_body() {
    let src = "build:\necho hi\n";
    let parsed = parse(FILE, src);
    assert_eq!(parsed.file.items.len(), 1, "the recipe itself is fine");
    let d = check(
        src,
        "expected `:=`, `(` or `:` after `echo`, found `hi`",
        "hi",
        Some("if this line is meant to be the body of `build`, indent it"),
    );
    assert!(d.notes.is_empty());

    // When the diagnostic already has a help, the hint becomes a note.
    let d = check("build: dep\nx = 1\n", "expected `:=`, found `=`", "=", Some("replace `=` with `:=`"));
    assert_eq!(d.notes, ["if this line is meant to be the body of `build`, indent it"]);

    // No hint once the recipe has a body or a blank line follows it.
    let d = err("build:\n    echo\nx = 1\n");
    assert!(d.notes.is_empty());
    let d = err("build:\n\nx = 1\n");
    assert!(d.notes.is_empty());
}

#[test]
fn make_style_one_liners() {
    check(
        "build: ./run.sh\n",
        "unexpected character `.`",
        ".",
        Some("the script of a recipe goes on the lines after the `:`, indented"),
    );
    check(
        "build: \"echo hi\"\n",
        "expected a dependency or end of line, found `\"`",
        "\"",
        Some("the script of a recipe goes on the lines after the `:`, indented"),
    );
    check(
        "@build:\n",
        "unexpected character `@`",
        "@",
        Some("jig does not echo the lines of a recipe; remove the `@`"),
    );
}

// ---- unterminated literals and interpolations --------------------------------------------

#[test]
fn unterminated_string() {
    let src = "x := \"abc\ny := 2\n";
    let d = check(src, "unterminated string", "\"", Some("add a closing `\"`"));
    assert_eq!(d.primary_span().unwrap().start, 5);
    assert_eq!(label(src, &d, 0).1, "string starts here");
    assert_eq!(parse(FILE, src).file.items.len(), 1, "parsing resumes on the next line");

    check("x := 'abc\ny := 2\n", "unterminated string", "'", Some("add a closing `'`"));
    check("x := \"abc\\", "unterminated string", "\"", Some("add a closing `\"`"));
    check("r(p: \"a\" | \"b):\n", "unterminated string", "\"", Some("add a closing `\"`"));
}

#[test]
fn unterminated_backtick() {
    let src = "x := `git describe\ny := 2\n";
    let d = check(src, "unterminated backtick", "`", Some("add a closing ```"));
    assert_eq!(label(src, &d, 0).1, "backtick starts here");
    assert_eq!(parse(FILE, src).file.items.len(), 1);
}

#[test]
fn runaway_string_is_pointed_out() {
    // The string swallows the next line's opening quote, so the error
    // surfaces later; a second label points back at where it began.
    let src = "x := \"abc\nbuild:\n    echo \"hi\"\n";
    let d = check(src, "expected end of line, found `hi`", "hi", None);
    assert_eq!(d.labels.len(), 2);
    assert_eq!(label(src, &d, 1), ("\"", "this string spans several lines; is its closing quote missing?".to_string()));
    assert_eq!(d.labels[1].span.start, 5);
}

#[test]
fn unterminated_interpolation_in_a_body() {
    let src = "build:\n    echo {{ name\n    echo ok\n";
    let d = check(
        src,
        "unterminated interpolation",
        "",
        Some("close the interpolation with `}}`, or write `{{{{` for a literal `{{`"),
    );
    assert_eq!(d.primary_span().unwrap().start as usize, "build:\n    echo {{ name".len());
    assert_eq!(label(src, &d, 0).1, "expected `}}`");
    assert_eq!(label(src, &d, 1), ("{{", "interpolation starts here".to_string()));

    let src = "build:\n    echo {{{ name }}\n";
    let d =
        check(src, "expected `}}}`, found `}`", "}", Some("an interpolation opened with `{{{` is closed with `}}}`"));
    assert_eq!(label(src, &d, 1), ("{{{", "interpolation starts here".to_string()));
}

#[test]
fn unterminated_interpolation_in_a_string() {
    let src = "x := \"hello {{name\"\ny := 2\n";
    let d = check(
        src,
        "expected `}}`, found `\"`",
        "\"",
        Some("close the interpolation with `}}`, or write `\\{{` for a literal `{{`"),
    );
    assert_eq!(d.primary_span().unwrap().start, 18);
    assert_eq!(label(src, &d, 1), ("{{", "interpolation starts here".to_string()));
    assert_eq!(parse(FILE, src).file.items.len(), 1);

    let src = "x := \"hello {{name";
    let d = check(
        src,
        "unterminated interpolation",
        "",
        Some("close the interpolation with `}}`, or write `\\{{` for a literal `{{`"),
    );
    assert_eq!(label(src, &d, 1), ("{{", "interpolation starts here".to_string()));

    check(
        "x := `echo {{name`\n",
        "expected `}}`, found ```",
        "`",
        Some("close the interpolation with `}}`, or write `{{{{` for a literal `{{`"),
    );
}

#[test]
fn junk_in_an_interpolation() {
    let src = "build:\n    echo {{ name bar }}\n";
    let d = check(
        src,
        "expected `}}`, found `bar`",
        "bar",
        Some("close the interpolation with `}}`, or write `{{{{` for a literal `{{`"),
    );
    assert_eq!(label(src, &d, 1), ("{{", "interpolation starts here".to_string()));

    // Shell text that happens to contain `{{`.
    let src = "build:\n    awk '{{ print $1 }}'\n";
    let d = check(
        src,
        "unexpected character `$`",
        "$",
        Some("close the interpolation with `}}`, or write `{{{{` for a literal `{{`"),
    );
    assert_eq!(label(src, &d, 1), ("{{", "interpolation starts here".to_string()));
}

#[test]
fn empty_interpolation() {
    check("build:\n    echo {{}}\n", "empty interpolation", "{{}}", Some("for a literal `{{`, write `{{{{`"));
    check("build:\n    echo {{{  }}}\n", "empty interpolation", "{{{  }}}", Some("for a literal `{{`, write `{{{{`"));
    check("x := \"a{{ }}b\"\n", "empty interpolation", "{{ }}", Some("for a literal `{{`, write `\\{{`"));
}

#[test]
fn forwarding_in_the_wrong_place() {
    check(
        "build:\n    echo {{{--x}}}\n",
        "expected an expression, found `--`",
        "--",
        Some("to forward an option, use two braces: `{{--name}}`"),
    );
    check(
        "x := \"{{--name}}\"\n",
        "expected an expression, found `--`",
        "--",
        Some("options can only be forwarded with `{{--name}}` in a recipe body"),
    );
    check("build:\n    echo {{--}}\n", "expected an option name after `--`, found `}`", "}", None);
    check(
        "x := \"{{{{\"\n",
        "expected an expression, found `{`",
        "{",
        Some("to write a literal `{{` in a string, use `\\{{`"),
    );
    check(
        "x := `echo {{{a}}}`\n",
        "expected an expression, found `{`",
        "{",
        Some("`{{{expr}}}` is only available in a recipe body; write `{{{{` for a literal `{{`"),
    );
}

#[test]
fn unknown_escape() {
    check(
        "x := \"a\\qb\"\n",
        "unknown escape `\\q`",
        "\\q",
        Some("the escapes are `\\n`, `\\t`, `\\r`, `\\\\`, `\\\"` and `\\{`; use a single-quoted string for raw text"),
    );
    check(
        "x := \"it\\'s\"\n",
        "unknown escape `\\'`",
        "\\'",
        Some("a `'` needs no escape inside a double-quoted string"),
    );
    check(
        "x := \"\\$HOME\"\n",
        "unknown escape `\\$`",
        "\\$",
        Some("`$` needs no escape; write `\\\\` for a backslash"),
    );
    check(
        "x := \"a\\é\"\n",
        "unknown escape `\\é`",
        "\\é",
        Some("the escapes are `\\n`, `\\t`, `\\r`, `\\\\`, `\\\"` and `\\{`; use a single-quoted string for raw text"),
    );
    check(
        "x := \"a\\\nb\"\n",
        "unknown escape: `\\` at the end of a line",
        "\\",
        Some("a string may span lines without it; write `\\\\` for a backslash"),
    );
}

#[test]
fn error_inside_a_string_that_spans_lines() {
    // The rest of the literal is skipped, not parsed as items.
    let src = "x := \"one \\q\ntwo\nthree\"\ny := 2\n";
    let parsed = parse(FILE, src);
    assert_eq!(parsed.diagnostics.len(), 1, "{}", render_all(src, &parsed));
    assert_eq!(parsed.file.items.len(), 1);

    let src = "x := \"one\ntwo {{ 1 + }}\nthree\"\ny := 2\n";
    let parsed = parse(FILE, src);
    assert_eq!(parsed.diagnostics.len(), 1, "{}", render_all(src, &parsed));
    assert_eq!(parsed.diagnostics[0].message, "expected an expression, found `}`");
    assert_eq!(parsed.file.items.len(), 1);

    let src = "x := `one\ntwo {{ ? }}\nthree`\ny := 2\n";
    let parsed = parse(FILE, src);
    assert_eq!(parsed.diagnostics.len(), 1, "{}", render_all(src, &parsed));
    assert_eq!(parsed.file.items.len(), 1);
}

// ---- brackets -----------------------------------------------------------------------------

#[test]
fn unclosed_parenthesis() {
    let src = "x := foo(a, b\ny := 2\n";
    let d = check(src, "unclosed `(`", "", Some("add the missing `)`"));
    assert_eq!(d.primary_span().unwrap().start as usize, "x := foo(a, b".len());
    assert_eq!(label(src, &d, 0).1, "expected `,` or `)`");
    assert_eq!(label(src, &d, 1), ("(", "unclosed `(` opened here".to_string()));
    assert_eq!(d.labels[1].span.start, 8);
    assert_eq!(parse(FILE, src).file.items.len(), 1, "the next item still parses");

    let src = "x := (1 + 2";
    let d = check(src, "unclosed `(`", "", Some("add the missing `)`"));
    assert_eq!(label(src, &d, 0).1, "expected `)`");
    assert_eq!(label(src, &d, 1).0, "(");
}

#[test]
fn unclosed_parameter_list() {
    let src = "build(a: int, b: string\n    echo hi\n";
    let d = check(src, "unclosed `(`", "", Some("add the missing `)`"));
    assert_eq!(d.primary_span().unwrap().start as usize, "build(a: int, b: string".len());
    assert_eq!(label(src, &d, 1), ("(", "unclosed `(` opened here".to_string()));

    let src = "build(target: string:\n    echo hi\n";
    let d = check(src, "expected `,` or `)`, found `:`", ":", Some("close the parameter list with `)` before the `:`"));
    assert_eq!(d.primary_span().unwrap().start, 20);
    assert_eq!(label(src, &d, 1), ("(", "unclosed `(` opened here".to_string()));

    let src = "deploy(\n    env: string,\n    --tag: string\n\nnext:\n    echo\n";
    let d = check(src, "unclosed `(`", "", Some("add the missing `)`"));
    assert_eq!(d.labels[1].span.start, 6);
    assert_eq!(parse(FILE, src).file.items.len(), 1);
}

#[test]
fn other_unclosed_brackets() {
    let src = "x := [1, 2\n";
    let d = check(src, "unclosed `[`", "", Some("add the missing `]`"));
    assert_eq!(label(src, &d, 1), ("[", "unclosed `[` opened here".to_string()));

    let src = "[private\nbuild:\n";
    let d = check(src, "unclosed `[`", "", Some("add the missing `]`"));
    assert_eq!(label(src, &d, 0).1, "expected `,` or `]`");

    let src = "x := if a { 1\ny := 2\n";
    let d = check(src, "unclosed `{`", "", Some("add the missing `}`"));
    assert_eq!(label(src, &d, 1), ("{", "unclosed `{` opened here".to_string()));

    let src = "build: (dep --release\n    echo\n";
    let d = check(src, "unclosed `(`", "", Some("add the missing `)`"));
    assert_eq!(label(src, &d, 0).1, "expected an argument or `)`");
}

#[test]
fn mismatched_brackets() {
    check("build(a: [string):\n", "expected `]`, found `)`", ")", None);
    check("x := [1, 2)\n", "expected `,` or `]`, found `)`", ")", None);
    check("x := f(1]\n", "expected `,` or `)`, found `]`", "]", None);
    check("x := (1]\n", "expected `)`, found `]`", "]", None);
}

// ---- bodies -------------------------------------------------------------------------------

#[test]
fn body_line_indented_less_than_the_first() {
    let src = "build:\n    echo a\n  echo b\n    echo c\n";
    let d = check(
        src,
        "body line is indented less than the first line of the body",
        "  ",
        Some("indent this line by at least 4 spaces"),
    );
    assert_eq!(d.primary_span().unwrap().start as usize, "build:\n    echo a\n".len());
    assert_eq!(label(src, &d, 0).1, "not indented enough");
    assert_eq!(label(src, &d, 1), ("    ", "the first line sets the indentation of the body".to_string()));

    check(
        "build:\n\t\techo a\n\techo b\n",
        "body line is indented less than the first line of the body",
        "\t",
        Some("indent this line by at least 2 tabs"),
    );
    check(
        "build:\n \techo a\n echo b\n",
        "body line is indented less than the first line of the body",
        " ",
        Some("indent this line by at least the same whitespace"),
    );
}

#[test]
fn tabs_and_spaces_mixed_in_a_body() {
    let src = "build:\n    echo a\n\techo b\n";
    let d = check(
        src,
        "inconsistent indentation in recipe body",
        "\t",
        Some("start every line of a body with the same whitespace as its first line"),
    );
    assert_eq!(label(src, &d, 0).1, "indented with tabs");
    assert_eq!(label(src, &d, 1), ("    ", "the first line is indented with spaces".to_string()));

    let src = "build:\n\techo a\n        echo b\n";
    let d = check(
        src,
        "inconsistent indentation in recipe body",
        "        ",
        Some("start every line of a body with the same whitespace as its first line"),
    );
    assert_eq!(label(src, &d, 0).1, "indented with spaces");
    assert_eq!(label(src, &d, 1), ("\t", "the first line is indented with tabs".to_string()));

    let src = "build:\n  echo a\n \techo b\n";
    let d = err(src);
    assert_eq!(label(src, &d, 0), (" \t", "indented with a mix of tabs and spaces".to_string()));
}

#[test]
fn a_bad_body_does_not_hide_the_next_item() {
    let src = "build:\n    echo a\n  echo b\n    echo c\n\ntest:\n    echo t\n";
    let parsed = parse(FILE, src);
    assert_eq!(parsed.diagnostics.len(), 1);
    assert_eq!(parsed.file.items.len(), 1);
}

#[test]
fn unexpected_indentation() {
    let src = "  x := 1\n";
    let d = check(
        src,
        "unexpected indentation",
        "  ",
        Some("items start in column one; only the lines of a recipe body are indented"),
    );
    assert_eq!(label(src, &d, 0).1, "this line is indented");
    check(
        "x := a\n  + b\n",
        "unexpected indentation",
        "  ",
        Some("to continue an expression on the next line, wrap it in parentheses"),
    );
    check(
        "x := 1\n\n\ty := 2\n",
        "unexpected indentation",
        "\t",
        Some("items start in column one; only the lines of a recipe body are indented"),
    );
    check("x := 1 +\n  2\n", "expected an expression, found end of line", "", None);
    check(
        "[private]\n  build:\n",
        "unexpected indentation",
        "  ",
        Some("items start in column one; only the lines of a recipe body are indented"),
    );
}

#[test]
fn comment_in_column_one_splits_a_body() {
    let src = "build:\n    one\n\n# two\n    three\n";
    let d = check(
        src,
        "unexpected indentation",
        "    ",
        Some("indent the comment to keep it, and the lines after it, in the body"),
    );
    assert_eq!(d.primary_span().unwrap().start as usize, "build:\n    one\n\n# two\n".len());
    assert_eq!(label(src, &d, 1), ("#", "this comment in column one ended the body of the recipe".to_string()));
    assert_eq!(parse(FILE, src).file.items.len(), 1);
}

// ---- parameters ---------------------------------------------------------------------------

#[test]
fn type_name_typos() {
    for (name, real) in [
        ("integer", "int"),
        ("str", "string"),
        ("boolean", "bool"),
        ("String", "string"),
        ("Int", "int"),
        ("number", "int"),
        ("double", "float"),
        ("strng", "string"),
        ("flaot", "float"),
        ("file", "path(file)"),
        ("dir", "path(dir)"),
        ("password", "secret"),
    ] {
        let src = format!("build(n: {name}):\n");
        let d = check(&src, &format!("unknown type `{name}`"), name, Some(&format!("did you mean `{real}`?")));
        assert_eq!(label(&src, &d, 0).1, "not a type");
    }
}

#[test]
fn unknown_types() {
    check(
        "build(n: widget):\n",
        "unknown type `widget`",
        "widget",
        Some(
            "the types are `string`, `int`, `float`, `bool`, `path`, `secret`, `choices(expr)`, `[T]` and `\"a\" | \"b\"`",
        ),
    );
    check(
        "build(n: list):\n",
        "unknown type `list`",
        "list",
        Some("a list type is written `[T]`, for example `[string]`"),
    );
    check(
        "build(n: enum):\n",
        "unknown type `enum`",
        "enum",
        Some("an enum is written `\"a\" | \"b\"`; computed values use `choices(expr)`"),
    );
    check(
        "build(env: dev | prod):\n",
        "unknown type `dev`",
        "dev",
        Some("enum values are string literals: `\"dev\" | ...`"),
    );
    check("build(n: ):\n", "expected a type, found `)`", ")", None);
    check("build(n: 5):\n", "expected a type, found `5`", "5", None);
}

#[test]
fn malformed_types() {
    check(
        "build(env: \"dev\" | prod):\n",
        "expected a string after `|`, found `prod`",
        "prod",
        Some("enum values are string literals: `\"prod\"`"),
    );
    check("build(env: \"dev\" | ):\n", "expected a string after `|`, found `)`", ")", None);
    check(
        "build(n: \"a{{x}}\" | \"b\"):\n",
        "an enum value cannot contain interpolations",
        "{{x}}",
        Some("for values computed at run time, use `choices(expr)`"),
    );
    check(
        "build(a: string[]):\n",
        "expected `,` or `)`, found `[`",
        "[",
        Some("a list type is written `[T]`, for example `[string]`"),
    );
    check(
        "build(a: int | string):\n",
        "expected `,` or `)`, found `|`",
        "|",
        Some("only string literals can be joined with `|`, as in `\"a\" | \"b\"`"),
    );
    check("build(n: string(5)):\n", "type `string` takes no arguments", "(", Some("write just `string`"));
    check("build(n: bool()):\n", "type `bool` takes no arguments", "(", Some("write just `bool`"));
    check("build(n: path(exist)):\n", "unknown path requirement `exist`", "exist", Some("did you mean `exists`?"));
    check(
        "build(n: path(directory)):\n",
        "unknown path requirement `directory`",
        "directory",
        Some("did you mean `dir`?"),
    );
    check("build(n: path()):\n", "expected `exists`, `file` or `dir`, found `)`", ")", None);
    check(
        "build(n: choices):\n",
        "expected `(` after `choices`, found `)`",
        ")",
        Some("`choices` takes the expression that lists the values: `choices(expr)`"),
    );
    check("build(n: choices()):\n", "expected an expression, found `)`", ")", None);
}

#[test]
fn malformed_ranges() {
    let help = Some("a range is written `min..max` with either bound optional, as in `int(1..16)`");
    check("build(n: int(5)):\n", "expected `..`, found `)`", ")", help);
    check("build(n: int(1, 5)):\n", "expected `..`, found `,`", ",", help);
    check("build(n: int(1-5)):\n", "expected `..`, found `-5`", "-5", help);
    check("build(n: int(1...5)):\n", "unexpected character `.`", ".", None);
    check(
        "build(n: float(a..b)):\n",
        "expected `..`, found `a`",
        "a",
        Some("a range is written `min..max` with either bound optional, as in `float(0.0..1.0)`"),
    );
    check("build(n: int(..)):\n", "range has no bounds", "..", Some("write just `int` for an unbounded value"));
    check(
        "build(n: int(1.5..2)):\n",
        "bounds of `int` must be whole numbers",
        "1.5",
        Some("use `float` for a fractional range"),
    );
    check(
        "build(n: int(1..5.0)):\n",
        "bounds of `int` must be whole numbers",
        "5.0",
        Some("use `float` for a fractional range"),
    );
    check("build(n: int(1..5 6)):\n", "expected `)`, found `6`", "6", None);
}

#[test]
fn short_options() {
    let src = "build(--jobs -jo: int):\n";
    let d = check(src, "short option `-jo` must be a single letter", "-jo", Some("use `-j`"));
    assert_eq!(label(src, &d, 0).1, "more than one character");
    check("build(--jobs -5):\n", "short option `-5` must be a single letter", "-5", None);
    check("build(--jobs -_):\n", "short option `-_` must be a single letter", "-_", None);
    check("build(--jobs -):\n", "expected a letter after `-`, found `)`", ")", None);
    check(
        "build(-j: int):\n",
        "short option `-j` has no long name",
        "-j",
        Some("a short form follows the long name, as in `--name -j`"),
    );
    check(
        "build(--jobs: int -j):\n",
        "expected `,` or `)`, found `-`",
        "-",
        Some("the short form goes directly after the name: `--name -n: type`"),
    );
    check("build(--):\n", "expected an option name after `--`, found `)`", ")", None);
    check("build(--5):\n", "expected an option name after `--`, found `5`", "5", None);
}

#[test]
fn parameter_separators() {
    check("build(a b):\n", "expected `,` or `)`, found `b`", "b", Some("separate parameters with `,`"));
    check("build(a --b):\n", "expected `,` or `)`, found `--`", "--", Some("separate parameters with `,`"));
    let src = "build(\n    a: int\n    b: int,\n):\n";
    let d = check(
        src,
        "expected `,` or `)`, found `b`",
        "b",
        Some("separate parameters with `,` and close the list with `)`"),
    );
    assert_eq!(label(src, &d, 1), ("(", "parameter list opened here".to_string()));
    let src = "build(\n    a: int,\n    b: int\n    echo hi\n";
    let d = check(
        src,
        "expected `,` or `)`, found `echo`",
        "echo",
        Some("separate parameters with `,` and close the list with `)`"),
    );
    assert_eq!(label(src, &d, 1), ("(", "parameter list opened here".to_string()));
    check("build(a,, b):\n", "expected a parameter or `)`, found `,`", ",", None);
    check("build(, a):\n", "expected a parameter or `)`, found `,`", ",", None);
    check(
        "build(a = 1: int):\n",
        "expected `,` or `)`, found `:`",
        ":",
        Some("the type comes before the default: `name: type = default`"),
    );
    check("build(a: int = ):\n", "expected an expression, found `)`", ")", None);
    check("build(a; b):\n", "unexpected character `;`", ";", None);
}

#[test]
fn just_style_parameter_sigils() {
    check(
        "build(+args):\n",
        "expected a parameter, found `+`",
        "+",
        Some("a parameter that takes several values has a list type: `args: [string]`"),
    );
    check(
        "build(*args):\n",
        "unexpected character `*`",
        "*",
        Some("a parameter that takes several values has a list type: `args: [string]`"),
    );
    check(
        "build($x):\n",
        "unexpected character `$`",
        "$",
        Some("every parameter is exported to the script already; remove the `$`"),
    );
}

// ---- attributes ---------------------------------------------------------------------------

#[test]
fn attribute_errors() {
    check(
        "[group: \"x\"]\nbuild:\n",
        "expected `(`, `,` or `]`, found `:`",
        ":",
        Some("attribute arguments go in parentheses: `[group(\"...\")]`"),
    );
    check(
        "[group \"x\"]\nbuild:\n",
        "expected `(`, `,` or `]`, found `\"`",
        "\"",
        Some("attribute arguments go in parentheses: `[group(\"...\")]`"),
    );
    check("[]\nbuild:\n", "expected an attribute name, found `]`", "]", None);
    check("[private confirm]\nbuild:\n", "expected `,` or `]`, found `confirm`", "confirm", None);
    check("[group(\"x\" \"y\")]\nbuild:\n", "expected `,` or `)`, found `\"`", "\"", None);
    check("[private] 5\n", "expected a recipe, `mod` or `alias` after the attribute, found `5`", "5", None);
    let src = "[private]\n";
    let d = check(src, "expected a recipe, `mod` or `alias` after the attribute, found end of file", "", None);
    assert_eq!(d.primary_span().unwrap().start, 9);
}

#[test]
fn attributes_on_the_wrong_item() {
    let help = Some("attributes apply to recipes, `mod` and `alias`");
    let d = check("[private]\nx := 1\n", "a variable cannot have attributes", "[private]", help);
    assert_eq!(d.labels[0].message, "not allowed here");
    check(
        "[private]\n[group(\"x\")]\nexport x := 1\n",
        "a variable cannot have attributes",
        "[private]\n[group(\"x\")]",
        help,
    );
    check("[private]\nset dotenv\n", "a setting cannot have attributes", "[private]", help);
    check("[private]\nimport \"x\"\n", "an import cannot have attributes", "[private]", help);
}

#[test]
fn broken_attribute_takes_its_item_with_it() {
    // A recipe is not parsed without the attributes written for it.
    let src = "[grup(\"x\"]\n[private]\n# comment\n\nbuild(\n    a,\n):\n    echo\n\n# Test it\ntest:\n";
    let parsed = parse(FILE, src);
    assert_eq!(parsed.diagnostics.len(), 1, "{}", render_all(src, &parsed));
    assert_eq!(parsed.file.items.len(), 1);
    let jig_model::ast::Item::Recipe(test) = &parsed.file.items[0] else { panic!() };
    assert_eq!(test.name.node, "test");
    assert_eq!(test.doc.as_deref(), Some("Test it"));

    let parsed = parse(FILE, "[private\nbuild:\n    echo\ntest:\n");
    assert_eq!(parsed.diagnostics.len(), 1);
    assert_eq!(parsed.file.items.len(), 1);
}

// ---- items --------------------------------------------------------------------------------

#[test]
fn item_start_errors() {
    check(")\n", "expected an item, found `)`", ")", None);
    check("\"text\"\n", "expected an item, found `\"`", "\"", None);
    check("42\n", "expected an item, found `42`", "42", None);
    check("é := 1\n", "unexpected character `é`", "é", Some("names are made of ASCII letters, digits, `_` and `-`"));
    check("3d-print:\n", "invalid number `3d-print`", "3d-print", Some("a name must start with a letter or `_`"));
}

#[test]
fn import_and_module_errors() {
    check(
        "import foo\n",
        "expected a path string after `import`, found `foo`",
        "foo",
        Some("quote the path: `import \"foo\"`"),
    );
    check(
        "import \"a{{b}}\"\n",
        "an import path cannot contain interpolations",
        "{{b}}",
        Some("write the path out in full"),
    );
    check("import \"a\" \"b\"\n", "expected end of line, found `\"`", "\"", None);
    check(
        "mod \"path\"\n",
        "expected a module name after `mod`, found `\"`",
        "\"",
        Some("name the module and then give its path: `mod name \"path\"`"),
    );
    check("mod db extra\n", "expected a path string or end of line, found `extra`", "extra", None);
    check("mod db \"a\" \"b\"\n", "expected end of line, found `\"`", "\"", None);
    check(
        "mod db \"{{x}}.jig\"\n",
        "a module path cannot contain interpolations",
        "{{x}}",
        Some("write the path out in full"),
    );
}

#[test]
fn alias_and_setting_errors() {
    check(
        "alias b := db::build\n",
        "expected end of line, found `::`",
        "::",
        Some("an alias can only name a recipe in the same module"),
    );
    check("alias b := \"build\"\n", "expected the name of a recipe, found `\"`", "\"", None);
    check("alias b\n", "expected `:=`, found end of line", "", None);
    check("alias b := build test\n", "expected end of line, found `test`", "test", None);
    check("set shell [\"a\"]\n", "expected `:=` or end of line, found `[`", "[", None);
    check("set shell := \n", "expected an expression, found end of line", "", None);
    check("export x\n", "expected `:=`, found end of line", "", None);
}

#[test]
fn dependency_errors() {
    check(
        "build: a, b\n",
        "expected a dependency or end of line, found `,`",
        ",",
        Some("dependencies are separated by spaces"),
    );
    check(
        "build: (a, b)\n",
        "expected an argument or `)`, found `,`",
        ",",
        Some("arguments are separated by spaces, as on the command line"),
    );
    check(
        "build: (a -v)\n",
        "expected an argument or `)`, found `-`",
        "-",
        Some("pass options by their long name, as in `--name`"),
    );
    check("build: ()\n", "expected the name of a recipe, found `)`", ")", None);
    check("build: db::\n", "expected a name after `::`, found end of line", "", None);
    check("build: (dep --x=)\n", "expected an expression, found `)`", ")", None);
    check("build: (dep --)\n", "expected an option name after `--`, found `)`", ")", None);
    check(
        "build: a && b\n",
        "expected a dependency or end of line, found `&&`",
        "&&",
        Some("every dependency runs before the recipe; list them without `&&`"),
    );
    check(
        "build: 5\n",
        "expected a dependency or end of line, found `5`",
        "5",
        Some("the script of a recipe goes on the lines after the `:`, indented"),
    );
}

// ---- expressions --------------------------------------------------------------------------

#[test]
fn missing_expressions() {
    let d = check("x := \n", "expected an expression, found end of line", "", None);
    assert_eq!(d.primary_span().unwrap().start, 4);
    check("x :=", "expected an expression, found end of file", "", None);
    check("x := 1 +\n", "expected an expression, found end of line", "", None);
    check("x := [1, , 2]\n", "expected an expression, found `,`", ",", None);
    check("x := f(,)\n", "expected an expression, found `,`", ",", None);
    check("x := ()\n", "expected an expression, found `)`", ")", None);
    check("x := !\n", "expected an expression, found end of line", "", None);
}

#[test]
fn operators_that_do_not_exist() {
    let minus = Some("there is no `-` operator; a negative number is written without a space, as in `-5`");
    check("x := a - b\n", "expected end of line, found `-`", "-", minus);
    check("x := - 5\n", "expected an expression, found `-`", "-", minus);
    check("x := a & b\n", "unexpected character `&`", "&", Some("logical and is written `&&`"));
    check("x := a | b\n", "expected end of line, found `|`", "|", None);
    check("x := a * b\n", "unexpected character `*`", "*", Some("the only arithmetic operator is `+`"));
    check("x := a < b\n", "unexpected character `<`", "<", Some("values can only be compared with `==` and `!=`"));
    check("x := a = b\n", "expected end of line, found `=`", "=", None);
    check(
        "x := a \\\n  + b\n",
        "unexpected character `\\`",
        "\\",
        Some("a line cannot be continued with `\\`; line ends are ignored inside `( )` and `[ ]`"),
    );
}

#[test]
fn chained_comparison() {
    let src = "x := a == b != c\n";
    let d = check(
        src,
        "comparisons cannot be chained",
        "!=",
        Some("group one side with parentheses, as in `(a == b) == c`"),
    );
    assert_eq!(label(src, &d, 0).1, "second comparison");
}

#[test]
fn if_errors() {
    let always = Some("`if` is an expression, so it always needs an `else` branch");
    check("x := if a { b }\ny := 1\n", "expected `else`, found end of line", "", always);
    check("x := if a { b } c\n", "expected `else`, found `c`", "c", always);
    check("x := if a b else c\n", "expected `{` after the condition, found `b`", "b", None);
    check("x := if a { b } else c\n", "expected `{` or `if` after `else`, found `c`", "c", None);
    check("x := if a { b c } else { d }\n", "expected `}`, found `c`", "c", None);
    check("x := if { b } else { c }\n", "expected an expression, found `{`", "{", None);
}

#[test]
fn number_errors() {
    check(
        "x := 1e5\n",
        "invalid number `1e5`",
        "1e5",
        Some("exponents are not supported; write the number out in full"),
    );
    check("x := 1_000\n", "invalid number `1_000`", "1_000", Some("a name must start with a letter or `_`"));
    check("x := 12abc\n", "invalid number `12abc`", "12abc", Some("a name must start with a letter or `_`"));
    let d = check(
        "x := 99999999999999999999\n",
        "integer `99999999999999999999` is out of range",
        "99999999999999999999",
        None,
    );
    assert_eq!(d.labels[0].message, "does not fit in a 64-bit integer");
    check(
        "x := -9223372036854775809\n",
        "integer `-9223372036854775809` is out of range",
        "-9223372036854775809",
        None,
    );
    let huge = format!("1{}.5", "0".repeat(400));
    // Long tokens are shortened in the message; the span still covers all of it.
    check(&format!("x := {huge}\n"), &format!("float `{}...` is out of range", &huge[..48]), &huge, None);
    let long = "a".repeat(500);
    check(&format!("x := 1 {long}\n"), &format!("expected end of line, found `{}...`", &long[..48]), &long, None);
    let d = err(&format!("r(p: {long}):\n"));
    assert_eq!(d.message, format!("unknown type `{}...`", &long[..48]));
    check("x := 1.5.2\n", "unexpected character `.`", ".", None);
}

#[test]
fn trailing_junk_after_an_item() {
    check("x := 1 2\n", "expected end of line, found `2`", "2", None);
    check("x := a b\n", "expected end of line, found `b`", "b", None);
    check("set dotenv := true false\n", "expected end of line, found `false`", "false", None);
    check("x := \"a\" \"b\"\n", "expected end of line, found `\"`", "\"", None);
}

#[test]
fn nesting_limits() {
    let deep = format!("x := {}1{}\n", "(".repeat(100), ")".repeat(100));
    let d = check(&deep, "expression is nested too deeply", "(", None);
    assert_eq!(d.labels[0].message, "more than 64 levels of nesting");

    let chain = format!("x := a{}\n", " + a".repeat(1000));
    let d = check(&chain, "expression is nested too deeply", "a", None);
    assert_eq!(d.labels[0].message, "more than 128 levels of nesting");

    // Just inside the limits.
    ok(&format!("x := {}1{}\n", "(".repeat(40), ")".repeat(40)));
    ok(&format!("x := a{}\n", " + a".repeat(120)));
}

// ---- conventions --------------------------------------------------------------------------

#[test]
fn diagnostics_are_errors_and_follow_the_message_conventions() {
    let sources = [
        "build target:\n",
        "x = 1\n",
        "build(a := 1):\n",
        "build(a)\n",
        "x := \"abc\n",
        "x := `abc\n",
        "build:\n    echo {{ a\n",
        "x := f(a\n",
        "build:\n    a\n  b\n",
        "build:\n    a\n\tb\n",
        "build(n: integer):\n",
        "build(--jobs -jo):\n",
        "  x := 1\n",
        "[private]\nx := 1\n",
        "x := 1e5\n",
        "x := a == b == c\n",
        "x := \"\\q\"\n",
        "build:\n    {{}}\n",
        "build(n: int(..)):\n",
        "build(n: string(1)):\n",
        "import \"{{a}}\"\n",
        "é\n",
    ];
    for src in sources {
        let d = err(src);
        assert_eq!(d.severity, Severity::Error);
        let first = d.message.chars().next().unwrap();
        assert!(first.is_lowercase() || first == '`', "message should start in lower case: {}", d.message);
        assert!(!d.message.ends_with('.'), "message should not end with a full stop: {}", d.message);
        for l in &d.labels {
            assert!(!l.message.is_empty() && !l.message.ends_with('.'), "label: {}", l.message);
        }
        if let Some(help) = &d.help {
            assert!(!help.ends_with('.'), "help should not end with a full stop: {help}");
        }
    }
}
