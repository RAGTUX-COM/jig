//! Robustness: recovery, hostile input, and invariants that hold for any input.

use super::demo::DEMOS;
use super::support::*;
use crate::{Parsed, parse};
use jig_model::ast::*;

/// Parses anything, checking what must hold for every input: spans are
/// valid, diagnostics are well-formed and in source order, and a parse
/// without diagnostics accounts for the whole file.
fn parse_any(src: &str) -> Parsed {
    let parsed = parse(FILE, src);
    check_spans(src, &parsed);
    for d in &parsed.diagnostics {
        assert!(!d.message.is_empty());
        assert!(d.is_error());
    }
    let starts: Vec<u32> =
        parsed.diagnostics.iter().map(|d| d.labels.iter().map(|l| l.span.start).min().unwrap()).collect();
    assert!(starts.windows(2).all(|w| w[0] <= w[1]), "diagnostics out of order in {src:?}: {starts:?}");
    let item_starts: Vec<u32> = parsed.file.items.iter().map(item_span).map(|s| s.start).collect();
    assert!(item_starts.windows(2).all(|w| w[0] < w[1]), "items out of order in {src:?}");
    parsed
}

fn item_span(item: &Item) -> jig_model::Span {
    match item {
        Item::Setting(s) => s.span,
        Item::Variable(v) => v.span,
        Item::Alias(a) => a.span,
        Item::Module(m) => m.span,
        Item::Import(i) => i.span,
        Item::Recipe(r) => r.span,
    }
}

fn names(parsed: &Parsed) -> Vec<String> {
    parsed
        .file
        .items
        .iter()
        .map(|i| match i {
            Item::Setting(s) => s.name.node.clone(),
            Item::Variable(v) => v.name.node.clone(),
            Item::Alias(a) => a.name.node.clone(),
            Item::Module(m) => m.name.node.clone(),
            Item::Import(i) => i.path.node.clone(),
            Item::Recipe(r) => r.name.node.clone(),
        })
        .collect()
}

// ---- recovery -----------------------------------------------------------------------

#[test]
fn three_broken_items_and_two_good_ones() {
    let src = "\
# A broken variable
version = \"1.0\"

# A good recipe
build(--release):
    cargo build {{--release}}

# A recipe with a bad parameter list
test(filter: strng,
     --jobs -j: int,
): build
    cargo test {{filter}}
    echo done

# A good recipe after it
[group(\"deploy\")]
deploy(env: \"dev\" | \"prod\"): build
    ./deploy {{env}}

# A recipe with a bad body
clean:
    rm -rf {{ out_dir
    echo cleaned
";
    let parsed = parse_any(src);
    assert_eq!(names(&parsed), ["build", "deploy"]);
    assert_eq!(parsed.diagnostics.len(), 3, "{}", render_all(src, &parsed));

    let d = &parsed.diagnostics[0];
    assert_eq!(d.message, "expected `:=`, found `=`");
    assert_eq!(text(src, d.primary_span().unwrap()), "=");
    let d = &parsed.diagnostics[1];
    assert_eq!(d.message, "unknown type `strng`");
    assert_eq!(text(src, d.primary_span().unwrap()), "strng");
    assert_eq!(d.help.as_deref(), Some("did you mean `string`?"));
    let d = &parsed.diagnostics[2];
    assert_eq!(d.message, "unterminated interpolation");
    assert_eq!(text(src, d.labels[1].span), "{{");

    // The good items are intact, docs and bodies included.
    let Item::Recipe(build) = &parsed.file.items[0] else { panic!() };
    assert_eq!(build.doc.as_deref(), Some("A good recipe"));
    assert_eq!(show_body(&build.body), "cargo build <--release>");
    let Item::Recipe(deploy) = &parsed.file.items[1] else { panic!() };
    assert_eq!(deploy.doc.as_deref(), Some("A good recipe after it"));
    assert_eq!(deploy.attributes[0].name.node, "group");
    assert_eq!(show_body(&deploy.body), "./deploy <env>");
}

#[test]
fn one_diagnostic_per_broken_item() {
    // Each of these has several things wrong with it, or leaves debris behind
    // (continuation lines, a body) that must not be reported separately.
    let cases = [
        "build(a: strng, b: integer, --c -cc):\n    echo {{ }}\n",
        "build(\n    a: strng,\n    b: int,\n): dep\n    echo hi\n",
        "x := [\n    1,\n    2 3,\n    4,\n]\n",
        "x := foo(\n  \"a\",\n  $,\n)\n",
        "x := foo(\n\"a\",\n$,\n\"b\",\n42,\n)\n",
        "x := [\n1,\n2 3,\n4,\n'five',\n]\ny := 1\n",
        "build target:\n    echo {{ target\n    echo }}\n",
        "x = if a {\n    1\n} else {\n    2\n}\n",
        "  indented := 1\n    more\n\t\tand more\n",
        "build:\n    ok\n  bad\n bad again\n    {{ bad }} {{\n",
        "[group(\"x\"\nbuild:\n    echo\n",
    ];
    for src in cases {
        let parsed = parse_any(src);
        assert_eq!(parsed.diagnostics.len(), 1, "for {src:?}:\n{}", render_all(src, &parsed));
    }
}

#[test]
fn independent_errors_are_all_reported() {
    let src = "a = 1\nb = 2\nc := 3\nd(x: str):\n    echo\ne:\n  one\n two\nf := )\ng := 4\n";
    let parsed = parse_any(src);
    assert_eq!(names(&parsed), ["c", "g"]);
    let messages: Vec<&str> = parsed.diagnostics.iter().map(|d| d.message.as_str()).collect();
    assert_eq!(
        messages,
        [
            "expected `:=`, found `=`",
            "expected `:=`, found `=`",
            "unknown type `str`",
            "body line is indented less than the first line of the body",
            "expected an expression, found `)`",
        ]
    );
}

#[test]
fn every_broken_line_is_reported_outside_brackets() {
    // Lines that cannot start an item are debris only after an error inside
    // brackets; otherwise each one is an error of its own.
    let parsed = parse_any("x = 1\n9lives := 2\n\"text\"\ny := 3\n");
    assert_eq!(parsed.diagnostics.len(), 3);
    assert_eq!(names(&parsed), ["y"]);
}

#[test]
fn doc_comment_survives_recovery() {
    let src = "x = 1\n# About y\ny := 2\n";
    let parsed = parse_any(src);
    assert_eq!(parsed.diagnostics.len(), 1);
    let Item::Variable(y) = &parsed.file.items[0] else { panic!() };
    assert_eq!(y.doc.as_deref(), Some("About y"));

    // ... but not across a blank line.
    let parsed = parse_any("x = 1\n# Not about y\n\ny := 2\n");
    let Item::Variable(y) = &parsed.file.items[0] else { panic!() };
    assert_eq!(y.doc, None);
}

#[test]
fn recovery_with_crlf() {
    let src = "x = 1\r\n# About y\r\ny := 2\r\nbuild(a: strng):\r\n    echo\r\n\r\nz := 3\r\n";
    let parsed = parse_any(src);
    assert_eq!(names(&parsed), ["y", "z"]);
    assert_eq!(parsed.diagnostics.len(), 2);
    assert_eq!(text(src, parsed.diagnostics[0].primary_span().unwrap()), "=");
    assert_eq!(text(src, parsed.diagnostics[1].primary_span().unwrap()), "strng");
}

// ---- hostile input ------------------------------------------------------------------

#[test]
fn every_prefix_of_the_demo_files() {
    for (name, src) in DEMOS {
        let full = names(&parse_any(src));
        for end in (0..=src.len()).filter(|i| src.is_char_boundary(*i)) {
            let prefix = &src[..end];
            let parsed = parse_any(prefix);
            // Truncation can break at most the item it cuts through.
            assert!(parsed.diagnostics.len() <= 1, "{name}[..{end}]:\n{}", render_all(prefix, &parsed));
            let got = names(&parsed);
            assert!(got.len() <= full.len());
            let complete = got.len().saturating_sub(1);
            assert_eq!(got[..complete], full[..complete], "{name}[..{end}]");
        }
    }
}

#[test]
fn every_prefix_of_the_demo_files_with_crlf() {
    for (_, src) in DEMOS {
        let src = src.replace('\n', "\r\n");
        for end in 0..=src.len() {
            let parsed = parse_any(&src[..end]);
            assert!(parsed.diagnostics.len() <= 1, "[..{end}]:\n{}", render_all(&src[..end], &parsed));
        }
    }
}

#[test]
fn every_suffix_of_the_demo_files() {
    for (_, src) in DEMOS {
        for start in (0..src.len()).filter(|i| src.is_char_boundary(*i)) {
            parse_any(&src[start..]);
        }
    }
}

#[test]
fn demo_files_with_one_character_removed_or_replaced() {
    let replacements =
        ["\"", "'", "`", "{{", "}}", "(", ")", "[", "]", "\n", " ", "#", ":", "\\", "é", "\t", "--", "="];
    for (_, src) in DEMOS {
        let boundaries: Vec<usize> = (0..=src.len()).filter(|i| src.is_char_boundary(*i)).collect();
        for w in boundaries.windows(2) {
            let removed = format!("{}{}", &src[..w[0]], &src[w[1]..]);
            parse_any(&removed);
        }
        // Replacing every character with every replacement is slow in debug
        // builds; a stride that is coprime to typical line lengths covers
        // every kind of position.
        for (n, w) in boundaries.windows(2).enumerate() {
            let r = replacements[n % replacements.len()];
            parse_any(&format!("{}{r}{}", &src[..w[0]], &src[w[1]..]));
            if n % 7 == 0 {
                for r in replacements {
                    parse_any(&format!("{}{r}{}", &src[..w[0]], &src[w[0]..]));
                }
            }
        }
    }
}

#[test]
fn assorted_garbage() {
    let cases = [
        "\0",
        "\0\0\0:=\0",
        "\u{feff}",
        "\u{feff}\u{feff}x := 1",
        "\r",
        "\r\r\n\r",
        "x := 1\r",
        "\n\r\n\r",
        "\t",
        "   ",
        "#",
        "#\r",
        "\"",
        "'",
        "`",
        "{{",
        "}}",
        "{{{{",
        "(",
        ")",
        "[",
        "]",
        "[[[[",
        "]]]]",
        ":",
        ":=",
        "::",
        "=",
        "--",
        "-",
        "..",
        "|",
        "||",
        "&",
        "&&",
        "!",
        "\\",
        "x",
        "x:",
        "x:=",
        "x(",
        "x(:",
        "x(--",
        "x(--a -",
        "x(a:",
        "x(a: [",
        "x(a: int(",
        "x(a: int(1..",
        "x(a: path(",
        "x(a: choices(",
        "x(a: \"",
        "x(a: \"a\" |",
        "x(a =",
        "x: (",
        "x: (a",
        "x: (a --",
        "x: (a --b=",
        "x: a::",
        "x:\n {{",
        "x:\n {{{",
        "x:\n {{--",
        "x:\n {{--a",
        "x:\n {{ \"",
        "x:\n {{ ( }}",
        "x:\n }}{{",
        "x:\n {{{{{{{{{",
        "x:\n\t{{a}}\n {{b}}",
        "x := \"{{",
        "x := \"{{ \"{{ \"{{",
        "x := `{{",
        "x := \"\\",
        "x := \"\\{",
        "x := if",
        "x := if a",
        "x := if a {",
        "x := if a { b",
        "x := if a { b }",
        "x := if a { b } else",
        "x := if a { b } else {",
        "x := if a { b } else if",
        "x := !",
        "x := [",
        "x := [,",
        "x := f(",
        "x := (",
        "x := 1.",
        "x := 1..",
        "x := .5",
        "x := -",
        "x := --",
        "x := 1 +",
        "x := a ==",
        "[",
        "[a",
        "[a(",
        "[a(\"",
        "[a]",
        "[a]\n",
        "[a]\n[",
        "[a]\n#",
        "[a]\n\n\n",
        "[a] [b] [c]",
        "set",
        "set ",
        "set x :=",
        "mod",
        "mod x \"",
        "import",
        "import \"",
        "alias",
        "alias a",
        "alias a :=",
        "export",
        "export a",
        "🦀 := 1",
        "x := \"🦀{{🦀}}🦀\"",
        "x:\n  🦀{{🦀}}🦀",
        "x(🦀):",
        "x(a: 🦀):",
        "# 🦀\n🦀",
        "x := 'a\u{0}b'",
        "x\u{a0}:= 1",
        "x := 1 \u{2028} y := 2",
        "\u{1}\u{2}\u{3}",
        "x := \"\\\u{0}\"",
        "x := \"a\\\r\nb\"",
    ];
    for src in cases {
        parse_any(src);
        // The same fragment in the middle and at the end of a file.
        let parsed = parse_any(&format!("a := 1\n{src}\nb := 2\n"));
        assert!(names(&parsed).contains(&"a".to_string()), "lost the item before {src:?}");
        parse_any(&format!("a:\n    echo\n{src}"));
        parse_any(&format!("{src}{src}{src}"));
        parse_any(&src.replace('\n', "\r\n"));
    }
}

/// A small deterministic generator, so failures are reproducible.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize
    }
}

#[test]
fn random_token_soup() {
    let pieces = [
        "x",
        "build",
        "set",
        "mod",
        "import",
        "alias",
        "export",
        "if",
        "else",
        "true",
        "false",
        "int",
        "string",
        "path",
        "choices",
        "dry-run",
        " ",
        " ",
        " ",
        "  ",
        "    ",
        "\t",
        "\n",
        "\n",
        "\n",
        "\r\n",
        "\n    ",
        "\n\n",
        ":",
        ":=",
        "::",
        "=",
        "==",
        "!=",
        "!",
        "||",
        "|",
        "&&",
        "&",
        "+",
        "/",
        "--",
        "-",
        "..",
        ".",
        ",",
        "(",
        ")",
        "[",
        "]",
        "{",
        "}",
        "{{",
        "}}",
        "{{{",
        "}}}",
        "{{{{",
        "\"",
        "\"",
        "'",
        "`",
        "\\",
        "\\n",
        "\\{",
        "#",
        "# c\n",
        "1",
        "-7",
        "1.5",
        "99999999999999999999",
        "1e5",
        "é",
        "🦀",
        "\0",
        "$",
        "@",
        "*",
        ";",
        "<",
    ];
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for _ in 0..4000 {
        let len = rng.next() % 40;
        let src: String = (0..len).map(|_| pieces[rng.next() % pieces.len()]).collect();
        parse_any(&src);
    }
}

#[test]
fn random_bytes() {
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    for _ in 0..2000 {
        let len = rng.next() % 64;
        let bytes: Vec<u8> = (0..len).map(|_| (rng.next() % 256) as u8).collect();
        parse_any(&String::from_utf8_lossy(&bytes));
        let ascii: String = bytes.iter().map(|b| (b % 0x60 + 0x20) as char).collect();
        parse_any(&ascii);
    }
}

#[test]
fn deep_nesting_does_not_overflow_the_stack() {
    let n = 100_000;
    let cases = [
        format!("x := {}", "(".repeat(n)),
        format!("x := {}", "[".repeat(n)),
        format!("x := {}", "!".repeat(n)),
        format!("x := {}1{}", "(".repeat(n), ")".repeat(n)),
        format!("x := {}", "f(".repeat(n)),
        format!("x := {}", "\"{{".repeat(n)),
        format!("x := {}", "`{{".repeat(n)),
        format!("x := {}", "if a { ".repeat(n)),
        format!("x := {}c", "if a { b } else ".repeat(n)),
        format!("x := a{}", " + a".repeat(n)),
        format!("x := a{}", " || a".repeat(n)),
        format!("x := a{}", " && a == a".repeat(n)),
        format!("x := {}a", "a / (a + ".repeat(n)),
        format!("x(a: {}", "[".repeat(n)),
        format!("x(a: {}string{}):", "[".repeat(n), "]".repeat(n)),
        format!("x(a: choices({}", "(".repeat(n)),
        format!("x: {}", "(a ".repeat(n)),
        format!("x: (a {}", "(".repeat(n)),
        "[a(".repeat(n),
        format!("x:\n    {{{{ {}", "(".repeat(n)),
        format!("x:\n    {}", "{{ \"".repeat(n)),
    ];
    for src in &cases {
        let parsed = parse_any(src);
        assert_eq!(parsed.diagnostics.len(), 1, "for {:?}...", &src[..40]);
        assert!(parsed.file.items.is_empty());
    }
}

#[test]
fn nesting_at_the_limit_needs_little_stack() {
    // The deepest inputs the parser accepts, and the same ones a little too
    // deep, on a stack a quarter the size of a default thread's. (An
    // unoptimised build needs about 300 KiB; an optimised one under 128.)
    let stack = 512 * 1024;
    let handle = std::thread::Builder::new().stack_size(stack).spawn(|| {
        let mut parsed = 0;
        for depth in [60, 61, 62, 63, 64, 65, 66, 200] {
            let cases = [
                format!("x := {}1{}\n", "(".repeat(depth), ")".repeat(depth)),
                format!("x := {}1{}\n", "[".repeat(depth), "]".repeat(depth)),
                format!("x := {}a\n", "!".repeat(depth)),
                format!("x := {}1{}\n", "f(".repeat(depth), ")".repeat(depth)),
                format!("x := {}a{}\n", "\"{{".repeat(depth / 2), "}}\"".repeat(depth / 2)),
                format!("x := {}c\n", "if a { b } else ".repeat(depth)),
                format!("x := {}c{}\n", "if a { ".repeat(depth / 2), " } else { d }".repeat(depth / 2)),
                format!("x(a: {}string{}):\n", "[".repeat(depth), "]".repeat(depth)),
                format!("x:\n    {{{{ {}1{} }}}}\n", "(".repeat(depth), ")".repeat(depth)),
                format!("x := a{}\n", " + a".repeat(depth * 2 - 1)),
            ];
            for src in &cases {
                let result = parse(FILE, src);
                parsed += result.file.items.len();
                // Dropping, comparing and printing the tree recurse too.
                assert_eq!(result.clone(), result);
                let _ = format!("{result:?}");
            }
        }
        parsed
    });
    let parsed = handle.unwrap().join().expect("the parser overflowed a small stack");
    assert!(parsed > 20, "most of these inputs are within the limits, but only {parsed} parsed");
}

#[test]
fn long_inputs_parse_in_linear_time() {
    // Sizes at which anything quadratic would take minutes.
    let n = 200_000;
    let cases = [
        "x := 1\n".repeat(n),
        "x = 1\n".repeat(n),
        "build:\n    echo {{a}}\n".repeat(n / 4),
        format!("x := [{}]", "1, ".repeat(n)),
        format!("x := \"{}\"", "{{a}} ".repeat(n)),
        format!("x := f({})", "\"s\", ".repeat(n)),
        format!("build({}):\n", "a: int, ".repeat(n)),
        format!("build: {}\n", "(a --b=1 c) ".repeat(n / 4)),
        format!("build:\n{}", "    line {{a}} {{{b}}} {{--c}}\n".repeat(n / 4)),
        format!("build:\n    {}\n", "{{a}}".repeat(n)),
        format!("x := {}", " ".repeat(n)),
        "\n".repeat(n),
        "# comment\n".repeat(n),
        format!("build(\n{}):\n", "    # doc\n    a,\n".repeat(n / 4)),
        "x := \"\n".repeat(n),
        "x := (\n".repeat(n),
        "    indented\n".repeat(n),
        format!("{}:", "a".repeat(n)),
        format!("x := {}", "9".repeat(n)),
        "a-".repeat(n),
    ];
    for src in &cases {
        parse_any(src);
    }
}
