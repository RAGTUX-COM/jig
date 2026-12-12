//! The diagnostics renderer, case by case. Expected output is inline so
//! that each layout can be read next to the input that produces it.

mod common;

use common::DEMO_DIR;
use jig_cli::{Context, render_diagnostics};
use jig_model::{Diagnostic, FileId, SourceMap, Span};
use std::path::PathBuf;

fn ctx() -> Context {
    common::ctx(80)
}

/// One file named `jigfile` in the demo directory.
fn one_file(text: &str) -> (SourceMap, FileId) {
    let mut sources = SourceMap::new();
    let file = sources.add(PathBuf::from(DEMO_DIR).join("jigfile"), text);
    (sources, file)
}

/// The span of the `nth` occurrence of `needle`.
fn find(sources: &SourceMap, file: FileId, needle: &str, nth: usize) -> Span {
    let text = sources.get(file).text();
    let start = text.match_indices(needle).nth(nth).map(|(i, _)| i).unwrap_or_else(|| panic!("no `{needle}` #{nth}"));
    Span::new(file, start, start + needle.len())
}

#[track_caller]
fn assert_renders(sources: &SourceMap, diagnostics: &[Diagnostic], expected: &str) {
    let actual = render_diagnostics(sources, diagnostics, &ctx());
    assert!(actual == expected, "--- expected\n{expected}\n--- actual\n{actual}\n---");
    for line in actual.lines() {
        assert_eq!(line.trim_end(), line, "trailing whitespace in {line:?}");
    }
}

#[test]
fn single_label_with_help() {
    let (sources, file) = one_file("[grup(\"deploy\")]\nbuild:\n    cargo build\n");
    let diagnostic = Diagnostic::error("unknown attribute `grup`")
        .with_label(find(&sources, file, "grup", 0), "not a known attribute")
        .with_help("did you mean `group`?");
    assert_renders(
        &sources,
        &[diagnostic],
        "\
error: unknown attribute `grup`
 --> jigfile:1:2
  |
1 | [grup(\"deploy\")]
  |  ^^^^ not a known attribute
  |
  = help: did you mean `group`?
",
    );
}

#[test]
fn two_labels_on_one_line() {
    let (sources, file) = one_file("deploy(env: string, env: int):\n    ./deploy\n");
    let diagnostic = Diagnostic::error("duplicate parameter `env`")
        .with_label(find(&sources, file, "env", 1), "declared again here")
        .with_label(find(&sources, file, "env", 0), "first declared here");
    assert_renders(
        &sources,
        &[diagnostic],
        "\
error: duplicate parameter `env`
 --> jigfile:1:21
  |
1 | deploy(env: string, env: int):
  |        --- first declared here
  |                     ^^^ declared again here
",
    );
}

#[test]
fn labels_on_different_lines() {
    let text = "alias b := build\n\n# Compile\nbuild:\n    cargo build\n\nalias b := test\ntest:\n";
    let (sources, file) = one_file(text);
    let diagnostic = Diagnostic::error("alias `b` is defined twice")
        .with_label(find(&sources, file, "b", 4), "defined again here")
        .with_label(find(&sources, file, "b", 0), "first defined here");
    assert_renders(
        &sources,
        &[diagnostic],
        "\
error: alias `b` is defined twice
 --> jigfile:7:7
  |
1 | alias b := build
  |       - first defined here
...
7 | alias b := test
  |       ^ defined again here
",
    );

    // Adjacent lines need no `...` between them.
    let (sources, file) = one_file("x := 1\nx := 2\n");
    let diagnostic = Diagnostic::error("variable `x` is defined twice")
        .with_label(find(&sources, file, "x", 1), "defined again here")
        .with_label(find(&sources, file, "x", 0), "first defined here");
    assert_renders(
        &sources,
        &[diagnostic],
        "\
error: variable `x` is defined twice
 --> jigfile:2:1
  |
1 | x := 1
  | - first defined here
2 | x := 2
  | ^ defined again here
",
    );
}

#[test]
fn multi_line_span_from_the_start_of_a_line() {
    let text = "# Build\nbuild(\n    --release,\n    --target: string\n    --jobs: int,\n):\n    cargo build\n";
    let (sources, file) = one_file(text);
    let diagnostic = Diagnostic::error("expected `,` or `)` between parameters")
        .with_label(find(&sources, file, "build(\n    --release,\n    --target: string", 0), "in this parameter list")
        .with_help("add a `,` after `--target: string`");
    assert_renders(
        &sources,
        &[diagnostic],
        "\
error: expected `,` or `)` between parameters
 --> jigfile:2:1
  |
2 | / build(
3 | |     --release,
4 | |     --target: string
  | |____________________^ in this parameter list
  |
  = help: add a `,` after `--target: string`
",
    );
}

#[test]
fn multi_line_span_from_the_middle_of_a_line() {
    let (sources, file) = one_file("x := [\n    1,\n    2\ny := 3\n");
    let diagnostic = Diagnostic::error("unclosed `[`")
        .with_label(find(&sources, file, "[\n    1,\n    2", 0), "this list is never closed");
    assert_renders(
        &sources,
        &[diagnostic],
        "\
error: unclosed `[`
 --> jigfile:1:6
  |
1 |   x := [
  |  ______^
2 | |     1,
3 | |     2
  | |_____^ this list is never closed
",
    );
}

#[test]
fn multi_line_span_with_a_label_inside_and_after() {
    let (sources, file) = one_file("build(\n    --jobs: itn,\n):\n    make\n");
    let diagnostic = Diagnostic::error("unknown type `itn`")
        .with_label(find(&sources, file, "itn", 0), "not a type")
        .with_label(find(&sources, file, "build(\n    --jobs: itn,\n)", 0), "in the parameters of `build`")
        .with_label(find(&sources, file, "make", 0), "body starts here");
    assert_renders(
        &sources,
        &[diagnostic],
        "\
error: unknown type `itn`
 --> jigfile:2:13
  |
1 | / build(
2 | |     --jobs: itn,
  | |             ^^^ not a type
3 | | ):
  | |_^ in the parameters of `build`
4 |       make
  |       ---- body starts here
",
    );
}

#[test]
fn long_multi_line_spans_are_elided() {
    let mut text = String::from("deploy(\n");
    for i in 1..=9 {
        text.push_str(&format!("    --opt{i},\n"));
    }
    text.push_str("):\n    ./deploy\n");
    let (sources, file) = one_file(&text);
    let end = text.find("):").unwrap() + 1;
    let diagnostic =
        Diagnostic::error("too many parameters").with_label(Span::new(file, 0, end), "eleven lines of them");
    assert_renders(
        &sources,
        &[diagnostic],
        "\
error: too many parameters
  --> jigfile:1:1
   |
 1 | / deploy(
 2 | |     --opt1,
...
10 | |     --opt9,
11 | | ):
   | |_^ eleven lines of them
",
    );
}

#[test]
fn tab_indented_line() {
    let (sources, file) = one_file("build:\n\tcargo biuld --release\n");
    let diagnostic = Diagnostic::warning("`biuld` is not a cargo command")
        .with_label(find(&sources, file, "biuld", 0), "did you mean `build`?");
    assert_renders(
        &sources,
        &[diagnostic],
        "\
warning: `biuld` is not a cargo command
 --> jigfile:2:8
  |
2 |     cargo biuld --release
  |           ^^^^^ did you mean `build`?
",
    );
}

#[test]
fn non_ascii_line() {
    let (sources, file) = one_file("# Grüße\ngreet(名前: string = 42, --größe: int = \"x\"):\n    echo hallo\n");
    let wide = Diagnostic::error("mismatched types")
        .with_label(find(&sources, file, "42", 0), "expected a string, found an integer")
        .with_label(find(&sources, file, "名前", 0), "for this parameter");
    let accented =
        Diagnostic::error("mismatched types").with_label(find(&sources, file, "\"x\"", 0), "expected an integer");
    assert_renders(
        &sources,
        &[wide, accented],
        "\
error: mismatched types
 --> jigfile:2:20
  |
2 | greet(名前: string = 42, --größe: int = \"x\"):
  |       ---- for this parameter
  |                      ^^ expected a string, found an integer

error: mismatched types
 --> jigfile:2:39
  |
2 | greet(名前: string = 42, --größe: int = \"x\"):
  |                                         ^^^ expected an integer

error: could not load jigfile due to 2 errors
",
    );
}

#[test]
fn span_at_end_of_file() {
    // After the final newline: point just past the last real line.
    let (sources, file) = one_file("build:\n    echo {{x\n");
    let eof = sources.get(file).text().len();
    let diagnostic = Diagnostic::error("unclosed interpolation").with_label(Span::empty(file, eof), "expected `}}`");
    let expected = "\
error: unclosed interpolation
 --> jigfile:2:13
  |
2 |     echo {{x
  |             ^ expected `}}`
";
    assert_renders(&sources, std::slice::from_ref(&diagnostic), expected);

    // The same without a final newline.
    let (sources, file) = one_file("build:\n    echo {{x");
    let eof = sources.get(file).text().len();
    let diagnostic = Diagnostic::error("unclosed interpolation").with_label(Span::empty(file, eof), "expected `}}`");
    assert_renders(&sources, &[diagnostic], expected);

    // A span reaching past the end is clamped rather than a panic.
    let (sources, file) = one_file("build:\n    echo {{x\n");
    let eof = sources.get(file).text().len();
    let diagnostic =
        Diagnostic::error("unclosed interpolation").with_label(Span::new(file, eof - 2, eof + 50), "expected `}}`");
    assert_renders(
        &sources,
        &[diagnostic],
        "\
error: unclosed interpolation
 --> jigfile:2:12
  |
2 |     echo {{x
  |            ^ expected `}}`
",
    );
}

#[test]
fn empty_file_and_empty_spans() {
    let (sources, file) = one_file("");
    let diagnostic = Diagnostic::error("the jigfile is empty").with_label(Span::empty(file, 0), "expected a recipe");
    assert_renders(
        &sources,
        &[diagnostic],
        "\
error: the jigfile is empty
 --> jigfile:1:1
  |
1 |
  | ^ expected a recipe
",
    );

    // An empty span in the middle of a line is an insertion point.
    let (sources, file) = one_file("build(--jobs int):\n");
    let at = sources.get(file).text().find(" int").unwrap();
    let diagnostic = Diagnostic::error("expected `:`").with_label(Span::empty(file, at), "");
    assert_renders(
        &sources,
        &[diagnostic],
        "\
error: expected `:`
 --> jigfile:1:13
  |
1 | build(--jobs int):
  |             ^
",
    );
}

#[test]
fn a_span_covering_a_line_break_stays_on_its_line() {
    let (sources, file) = one_file("set shell := \nbuild:\n");
    let newline = sources.get(file).text().find('\n').unwrap();
    let diagnostic = Diagnostic::error("expected an expression")
        .with_label(Span::new(file, newline, newline + 1), "the line ends here");
    assert_renders(
        &sources,
        &[diagnostic],
        "\
error: expected an expression
 --> jigfile:1:14
  |
1 | set shell :=
  |              ^ the line ends here
",
    );
}

#[test]
fn no_labels_notes_and_multi_line_help() {
    let sources = SourceMap::new();
    let diagnostic = Diagnostic::error("module cycle: `a` -> `b` -> `a`")
        .with_help("break the cycle:\nmove the shared recipes into a third module")
        .with_note("modules are loaded depth first")
        .with_note("this is the second note");
    assert_renders(
        &sources,
        &[diagnostic, Diagnostic::warning("nothing to point at")],
        "\
error: module cycle: `a` -> `b` -> `a`
 = help: break the cycle:
         move the shared recipes into a third module
 = note: modules are loaded depth first
 = note: this is the second note

warning: nothing to point at
",
    );
}

#[test]
fn labels_in_two_files() {
    let mut sources = SourceMap::new();
    let root = sources.add(PathBuf::from(DEMO_DIR).join("jigfile"), "mod db\n\nmigrate:\n    echo root\n");
    let db = sources
        .add(PathBuf::from(DEMO_DIR).join("db/mod.jig"), "# Database\n\n\n\n\n\n\n\n\n\n\nimport \"../jigfile\"\n");
    let outside = sources.add("/elsewhere/lib.jig", "x := 1\n");
    let diagnostic = Diagnostic::error("import cycle")
        .with_label(find(&sources, db, "import \"../jigfile\"", 0), "imports the root jigfile")
        .with_label(find(&sources, root, "mod db", 0), "which loads this module")
        .with_label(find(&sources, outside, "x", 0), "paths outside the working directory stay absolute");
    assert_renders(
        &sources,
        &[diagnostic],
        "\
error: import cycle
  --> db/mod.jig:12:1
   |
12 | import \"../jigfile\"
   | ^^^^^^^^^^^^^^^^^^^ imports the root jigfile
  ::: jigfile:1:1
   |
 1 | mod db
   | ------ which loads this module
  ::: /elsewhere/lib.jig:1:1
   |
 1 | x := 1
   | - paths outside the working directory stay absolute
",
    );
}

#[test]
fn paths_above_the_working_directory_are_relative() {
    let mut sources = SourceMap::new();
    let root = sources.add(PathBuf::from(DEMO_DIR).join("jigfile"), "mod db\n");
    let db = sources.add(PathBuf::from(DEMO_DIR).join("db/mod.jig"), "x := \n");
    let diagnostic = Diagnostic::error("expected an expression")
        .with_label(Span::empty(db, 5), "here")
        .with_label(find(&sources, root, "mod db", 0), "loaded from here");
    // Run from `<project>/src/app`.
    let ctx = Context { cwd: Some(PathBuf::from(DEMO_DIR).join("src/app")), ..Context::plain(80) };
    assert_eq!(
        render_diagnostics(&sources, std::slice::from_ref(&diagnostic), &ctx),
        "\
error: expected an expression
 --> ../../db/mod.jig:1:6
  |
1 | x :=
  |      ^ here
 ::: ../../jigfile:1:1
  |
1 | mod db
  | ------ loaded from here
"
    );
    // Too far below the project to count the dots: absolute.
    let ctx = Context { cwd: Some(PathBuf::from(DEMO_DIR).join("a/b/c/d/e")), ..Context::plain(80) };
    let far = render_diagnostics(&sources, &[diagnostic], &ctx);
    assert!(far.contains(" --> /work/demo/db/mod.jig:1:6\n") && far.contains(" ::: /work/demo/jigfile:1:1\n"), "{far}");
}

#[test]
fn control_characters_never_reach_the_terminal() {
    let mut sources = SourceMap::new();
    let file = sources.add(PathBuf::from(DEMO_DIR).join("jig\x1b]0;x\x07file"), "build:\n    echo \x1b[2J \x07done\n");
    let diagnostic = Diagnostic::error("bad \x1b[31m thing")
        .with_label(find(&sources, file, "done", 0), "here\x1b[2J")
        .with_help("try \x1b]0;owned\x07 this\nand\x07 that")
        .with_note("note\u{9b}1m");
    for ctx in [common::ctx(80), common::colored_ctx(80)] {
        let rendered = render_diagnostics(&sources, std::slice::from_ref(&diagnostic), &ctx);
        // Only jig's own colour sequences, if any.
        let mut rest = rendered.as_str();
        let mut text = String::new();
        while let Some(at) = rest.find("\x1b[") {
            text.push_str(&rest[..at]);
            let end = rest[at..].find('m').expect("an SGR sequence") + at;
            assert!(rest[at + 2..end].chars().all(|c| c.is_ascii_digit() || c == ';'), "{rendered:?}");
            rest = &rest[end + 1..];
        }
        text.push_str(rest);
        assert!(!text.chars().any(|c| c.is_control() && c != '\n'), "{rendered:?}");
    }
    assert_eq!(
        render_diagnostics(&sources, &[diagnostic], &common::ctx(80)),
        "\
error: bad \u{fffd}[31m thing
 --> jig\u{fffd}]0;x\u{fffd}file:2:16
  |
2 |     echo \u{fffd}[2J \u{fffd}done
  |                ^^^^ here\u{fffd}[2J
  |
  = help: try \u{fffd}]0;owned\u{fffd} this
          and\u{fffd} that
  = note: note\u{fffd}1m
"
    );
}

#[test]
fn summary_counts_errors_and_warnings() {
    let (sources, file) = one_file("a:\nb:\nc:\n");
    let error = |name: &str| {
        Diagnostic::error(format!("recipe `{name}` has no body")).with_label(find(&sources, file, name, 0), "")
    };
    let warning = Diagnostic::warning("unused variable `x`");
    let render = |diagnostics: &[Diagnostic]| render_diagnostics(&sources, diagnostics, &ctx());

    assert!(!render(&[error("a")]).contains("could not load"), "one error needs no summary");
    assert!(!render(&[warning.clone(), warning.clone()]).contains("could not load"), "warnings are not failures");
    assert!(render(&[error("a"), error("b")]).ends_with("\nerror: could not load jigfile due to 2 errors\n"));
    assert!(
        render(&[error("a"), warning.clone(), error("b"), error("c")])
            .ends_with("\nerror: could not load jigfile due to 3 errors; 1 warning emitted\n")
    );
    assert!(
        render(&[error("a"), warning.clone(), error("b"), warning])
            .ends_with("\nerror: could not load jigfile due to 2 errors; 2 warnings emitted\n")
    );
    assert_eq!(render(&[]), "");
}

#[test]
fn labels_with_unknown_files_are_skipped() {
    let (sources, _) = one_file("build:\n");
    let diagnostic =
        Diagnostic::error("stale span").with_label(Span::new(FileId(7), 0, 3), "nowhere").with_help("still shown");
    assert_renders(&sources, &[diagnostic], "error: stale span\n = help: still shown\n");
}

#[test]
fn colour_distinguishes_primary_and_secondary() {
    let (sources, file) = one_file("deploy(env: string, env: int):\n");
    let labels = |d: Diagnostic| {
        d.with_label(find(&sources, file, "env", 1), "declared again here")
            .with_label(find(&sources, file, "env", 0), "first declared here")
            .with_help("rename one")
    };
    let ctx = common::colored_ctx(80);
    let error = render_diagnostics(&sources, &[labels(Diagnostic::error("duplicate parameter `env`"))], &ctx);
    assert_eq!(
        error,
        "\
\x1b[1;31merror\x1b[0m\x1b[1m: duplicate parameter `env`\x1b[0m
 \x1b[1;34m-->\x1b[0m jigfile:1:21
  \x1b[1;34m|\x1b[0m
\x1b[1;34m1 |\x1b[0m deploy(env: string, env: int):
  \x1b[1;34m|\x1b[0m        \x1b[1;34m--- first declared here\x1b[0m
  \x1b[1;34m|\x1b[0m                     \x1b[1;31m^^^ declared again here\x1b[0m
  \x1b[1;34m|\x1b[0m
  \x1b[1;34m=\x1b[0m \x1b[1;32mhelp:\x1b[0m rename one
"
    );
    // A warning's primary label is yellow, not red.
    let warning = render_diagnostics(&sources, &[labels(Diagnostic::warning("shadowed parameter"))], &ctx);
    assert!(warning.starts_with("\x1b[1;33mwarning\x1b[0m\x1b[1m: shadowed parameter\x1b[0m\n"), "{warning:?}");
    assert!(warning.contains("\x1b[1;33m^^^ declared again here\x1b[0m"), "{warning:?}");
    assert!(!warning.contains("\x1b[1;31m"), "{warning:?}");
    // Without colour, not a single escape.
    let plain =
        render_diagnostics(&sources, &[labels(Diagnostic::error("duplicate parameter `env`"))], &common::ctx(80));
    assert!(!plain.contains('\x1b'));
}
