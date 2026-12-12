//! `{{expr}}` in scripts: adversarial and differential tests.
//!
//! A value never becomes part of a script: it is passed in an environment
//! variable, and the script refers to that variable. The differential tests
//! render real recipes with hostile values in every supported place of a
//! script, run them with every POSIX shell installed here, and require two
//! things of each run: what the script prints is, byte for byte, the value;
//! and no marker file appears, which is what every hostile value tries to
//! create.
//!
//! (`src/tests/robust.rs` tests the other half: that a reference written in
//! the *wrong* form for its place still does not run anything.)

mod common;

use common::hostile::{
    BASH_SNIPPETS, BREAKOUTS, MARK, Random, SNIPPETS, assert_no_marker, corpus, positions, shells, soup,
    takes_variable_names,
};
use common::{Fixture, invocation, only_error, project, run_with};
use jig_model::{Invocation, StepStatus, Value};
use std::path::Path;

// ---- places ----------------------------------------------------------------

/// One way of putting a value into a script.
struct Place {
    name: String,
    /// The script text for parameter `v`: prints the expected output and
    /// nothing else. `@` stands for the interpolation `{{v}}`.
    template: String,
    /// What the script prints for a value.
    expected: Box<dyn Fn(&str) -> String>,
}

fn place(name: &str, template: &str, expected: impl Fn(&str) -> String + 'static) -> Place {
    Place { name: name.to_string(), template: template.to_string(), expected: Box::new(expected) }
}

fn same(value: &str) -> String {
    value.to_string()
}

/// What `$(...)` leaves of a command's output: the trailing newlines go.
fn substituted(output: &str) -> String {
    output.trim_end_matches('\n').to_string()
}

fn places() -> Vec<Place> {
    vec![
        // A word of its own.
        place("word", "printf '%s' @", same),
        place("word in a pipeline", "printf '%s' @ | cat", same),
        place("word in a subshell", "(printf '%s' @)", same),
        place("word in a group", "{ printf '%s' @; }", same),
        place("word in a condition", "if true; then printf '%s' @; fi", same),
        place("word in a loop", "for w in @; do printf '%s' \"$w\"; done", same),
        place("word in a function", "show() { printf '%s' \"$1\"; }; show @", same),
        place("word after a here-document", "cat <<EOF\nfixed\nEOF\nprintf '%s' @", |v| format!("fixed\n{v}")),
        place("word in a case clause", "case x in x) printf '%s' @;; esac", same),
        place("subject of a case", "case @ in *) printf '%s' matched;; esac", |_| "matched".to_string()),
        place("pattern of a case", "case x in @) printf yes;; *) printf no;; esac", |v| {
            if v == "x" { "yes" } else { "no" }.to_string()
        }),
        // Glued to other text.
        place("word with a prefix", "printf '%s' pre@", |v| format!("pre{v}")),
        place("word with a suffix", "printf '%s' @post", |v| format!("{v}post")),
        place("word inside text", "printf '%s' pre@post", |v| format!("pre{v}post")),
        place("option value", "printf '%s' --opt=@", |v| format!("--opt={v}")),
        place("path prefix", "printf '%s' @/file", |v| format!("{v}/file")),
        place("next to quoted text", "printf '%s' \"a \"@' b'", |v| format!("a {v} b")),
        place("twice in a word", "printf '%s' @@", |v| format!("{v}{v}")),
        place("assignment", "x=@; printf '%s' \"$x\"", same),
        place("assignment before a command", "x=@ sh -c 'printf %s \"$x\"'", same),
        place("assignment with text", "x=a@b; printf '%s' \"$x\"", |v| format!("a{v}b")),
        place("before a redirection", "printf '%s' @>out; cat out", same),
        place("after a variable", "n=N; printf '%s' $n@", |v| format!("N{v}")),
        place("after an escaped backslash", "printf '%s' \\\\@", |v| format!("\\{v}")),
        place("after an escaped dollar", "printf '%s' \\$@", |v| format!("${v}")),
        // Inside double quotes.
        place("double quotes", "printf '%s' \"@\"", same),
        place("double quotes with text", "printf '%s' \"a @ b\"", |v| format!("a {v} b")),
        place("double quotes after a variable", "n=N; printf '%s' \"${n}@\"", |v| format!("N{v}")),
        place("double quotes after a bare variable", "n=N; printf '%s' \"$n@\"", |v| format!("N{v}")),
        place("double quotes after a variable and a colon", "d=D; printf '%s' \"$d:@\"", |v| format!("D:{v}")),
        place("double quotes after an escape", "printf '%s' \"\\\\@\"", |v| format!("\\{v}")),
        place("double quotes twice", "printf '%s' \"@ and @\"", |v| format!("{v} and {v}")),
        // Inside single quotes.
        place("single quotes", "printf '%s' '@'", same),
        place("single quotes with text", "printf '%s' 'a @ b'", |v| format!("a {v} b")),
        place("single quotes after a backslash", "printf '%s' 'a\\@'", |v| format!("a\\{v}")),
        place("single quotes after a dollar", "printf '%s' 'a$@'", |v| format!("a${v}")),
        place("single quotes twice", "printf '%s' '@ and @'", |v| format!("{v} and {v}")),
        // Inside a comment: nothing of the value shows, and the next line runs.
        place("comment", "printf '%s' ok # @\nprintf '%s' .", |_| "ok.".to_string()),
        place("comment line", "# note: @\nprintf '%s' ok", |_| "ok".to_string()),
        place("comment in a substitution", "printf '%s' \"$(printf ok # @\n)\"", |_| "ok".to_string()),
        // Inside `$(...)`, in each of those.
        place("substitution, word", "printf '%s' \"$(printf '%s' @)\"", substituted),
        place("substitution, double quotes", "printf '%s' \"$(printf '%s' \"@\")\"", substituted),
        place("substitution, single quotes", "printf '%s' \"$(printf '%s' '@')\"", substituted),
        place("substitution, glued", "printf '%s' \"$(printf '%s' pre@post)\"", |v| format!("pre{v}post")),
        place("substitution in an assignment", "x=$(printf '%s' @); printf '%s' \"$x\"", substituted),
        place("substitution with text around", "printf '%s' \"a $(printf '%s' \"b @ c\") d\"", |v| {
            format!("a b {v} c d")
        }),
        place("double quotes after a substitution", "printf '%s' \"$(printf a) @\"", |v| format!("a {v}")),
        place("nested substitutions", "printf '%s' \"$(printf '%s' \"$(printf '%s' @)\")\"", substituted),
        place("substitution with a case", "printf '%s' \"$(case x in (x) printf '%s' @;; esac)\"", substituted),
        place("process substitution", "cat <(printf '%s' @)", same),
        // In a here-document whose delimiter is not quoted.
        place("here-document", "cat <<EOF\n@\nEOF", |v| format!("{v}\n")),
        place("here-document with text", "cat <<EOF\nto @ and \"@\" '@' # @\nEOF", |v| {
            format!("to {v} and \"{v}\" '{v}' # {v}\n")
        }),
        place("here-document with stripped tabs", "cat <<-EOF\n\tx @\n\tEOF", |v| format!("x {v}\n")),
        place("here-document after a variable", "n=N; cat <<EOF\n$n@ ${n}@ $n:@\nEOF", |v| {
            format!("N{v} N{v} N:{v}\n")
        }),
        place("here-document with a substitution", "cat <<EOF\n$(printf '%s' @)\nEOF", |v| {
            format!("{}\n", substituted(v))
        }),
        place("here-document with a quoted substitution", "cat <<EOF\n$(printf '%s' \"a @\")\nEOF", |v| {
            format!("{}\n", substituted(&format!("a {v}")))
        }),
        place("here-document in a substitution", "printf '%s' \"$(cat <<EOF\n@\nEOF\n)\"", substituted),
        place("two here-documents", "cat <<A; cat <<B\n@\nA\n@\nB", |v| format!("{v}\n{v}\n")),
        place("here-document with a default", "cat <<EOF\n${JIG_TEST_UNSET:-@}\nEOF", |v| format!("{v}\n")),
        place("here-document line that starts like its end", "cat <<EOF\nEOF@\nEOF", |v| format!("EOF{v}\n")),
        place("here-document after an escaped dollar", "cat <<EOF\n\\$@\nEOF", |v| format!("${v}\n")),
        // The word of a default.
        place("default word", "printf '%s' \"${JIG_TEST_UNSET:-@}\"", same),
        place("default word, unquoted", "printf '%s' ${JIG_TEST_UNSET:-@}", same),
        place("default word with text", "printf '%s' \"${JIG_TEST_UNSET:-a @ b}\"", |v| format!("a {v} b")),
        place("default word, unquoted, with text", "printf '%s' ${JIG_TEST_UNSET:-a@b}", |v| format!("a{v}b")),
        place("default word in quotes within quotes", "printf '%s' \"${JIG_TEST_UNSET:-\"@\"}\"", same),
        place("default word in double quotes", "printf '%s' ${JIG_TEST_UNSET:-\"a @\"}", |v| format!("a {v}")),
        place("default word in single quotes", "printf '%s' ${JIG_TEST_UNSET:-'a @'}", |v| format!("a {v}")),
        place("default word without a colon", "printf '%s' \"${JIG_TEST_UNSET-@}\"", same),
        place("alternative word", "x=1; printf '%s' \"${x:+@}\"", same),
        place(
            "assigned default",
            "unset JIG_TEST_ASSIGNED; : \"${JIG_TEST_ASSIGNED:=@}\"; printf '%s' \"$JIG_TEST_ASSIGNED\"",
            same,
        ),
        place("default of a positional parameter", "printf '%s' \"${1:-@}\"", same),
        place("default in a default", "printf '%s' \"${JIG_TEST_UNSET:-${JIG_TEST_UNSET:-@}}\"", same),
        place("substitution in a default", "printf '%s' \"${JIG_TEST_UNSET:-$(printf '%s' @)}\"", substituted),
        // After static text that is hard to read: these check that jig and
        // the shells agree on where the interpolation stands.
        place("after an escaped quote in double quotes", "printf '%s%s' \"a\\\"b\" @", |v| format!("a\"b{v}")),
        place("after a quote inside single quotes", "printf '%s%s' 'it'\\''s' @", |v| format!("it's{v}")),
        place("after a parenthesis in quotes in a substitution", "printf '%s%s' \"$(printf '%s' ')')\" @", |v| {
            format!("){v}")
        }),
        place("after an escaped parenthesis in a substitution", "printf '%s%s' \"$(printf '%s' \\) )\" @", |v| {
            format!("){v}")
        }),
        place("after a parameter expansion", "printf '%s' \"${JIG_TEST_UNSET:-d}\"@", |v| format!("d{v}")),
        place("after a nested parameter expansion", "printf '%s' \"${JIG_TEST_UNSET:-\"a b\"}\"@", |v| {
            format!("a b{v}")
        }),
        place("after an expansion with a default command", "printf '%s' \"${JIG_TEST_UNSET:-$(printf d)} @\"", |v| {
            format!("d {v}")
        }),
        place("after arithmetic", "printf '%s' \"$(( (1 + 2) * 3 ))\"@", |v| format!("9{v}")),
        place("after unquoted arithmetic", "printf '%s' $((1 + 2))@", |v| format!("3{v}")),
        place("inside a command in arithmetic", "printf '%s' \"$(( $(printf '%s' 4; : @) + 1 ))\"", |_| {
            "5".to_string()
        }),
        place("after a simple backquote substitution", "printf '%s' \"`printf x`\"@", |v| format!("x{v}")),
        place("after the argument count", "printf '%s' \"$#\"@", |v| format!("0{v}")),
        place("after a length expansion", "x=abc; printf '%s' ${#x}@", |v| format!("3{v}")),
        place("after the argument count in braces", "printf '%s' ${#}@ \"${#}@\"", |v| format!("0{v}0{v}")),
        place("after a variable and a colon", "d=D; printf '%s' $d:@", |v| format!("D:{v}")),
        place("after a comment full of quotes", ": # it's a \"comment\" with $( and `\nprintf '%s' @", same),
        place(
            "after a quoted here-document",
            "cat <<'EOF' >/dev/null\n\"unbalanced $( ' ` \\\nEOF\nprintf '%s' @",
            same,
        ),
        place(
            "after a here-document full of quotes",
            "cat <<EOF >/dev/null\n\"unbalanced ' quotes\nEOF\nprintf '%s' \"@\"",
            same,
        ),
        place("after a here-document with stripped tabs", "cat <<-EOF\n\tbody\n\tEOF\nprintf '%s' @", |v| {
            format!("body\n{v}")
        }),
        place("after two here-documents", "cat <<A >/dev/null; cat <<B\na\nA\nb\nB\nprintf '%s' @", |v| {
            format!("b\n{v}")
        }),
        place("on the line of a here-document", "cat <<EOF; printf '%s' @\nbody\nEOF", |v| format!("body\n{v}")),
        place("in a case in a subshell", "(case x in x) printf '%s' \"@\";; esac)", same),
        place("after a case in a subshell", "(case x in x) :;; esac); printf '%s' \"@\"", same),
        place("after nested cases", "case x in x) case y in y) :;; esac;; esac; printf '%s' '@'", same),
        place("after a line continuation", "printf '%s' \\\n  @", same),
        place("glued across a line continuation", "printf '%s' pre\\\n@", |v| format!("pre{v}")),
        place("after a continuation in double quotes", "printf '%s' \"a\\\nb@\"", |v| format!("ab{v}")),
        place("after a function definition", "f() { :; }; f; printf '%s' @", same),
        place("after a test", "[ 1 = 1 ] && printf '%s' @", same),
        place("in a test", "if [ @ = @ ]; then printf '%s' same; fi", |_| "same".to_string()),
        // (`[` only compares: what it makes of a value that is not a
        // number differs from shell to shell, but it runs nothing.)
        place("in a test of a number", "[ @ -eq 1 ] 2>/dev/null; printf done", |_| "done".to_string()),
        place("after a subshell with quotes", "(: ')' \"(\" \\( ); printf '%s' \"@\"", same),
        place(
            "deep in quotes and substitutions",
            "printf '%s' \"$(printf '%s' \"a 'b' $(printf '%s' \"c\") d\") @\"",
            |v| format!("a 'b' c d {v}"),
        ),
        place("with a comment after it", "printf '%s' @ # it's \"here\"\nprintf '%s' .", |v| format!("{v}.")),
        place("as an argument that looks like an assignment", "printf '%s' @=1", |v| format!("{v}=1")),
        place("before a redirection across a continuation", "printf '%s' @\\\n>out; cat out", same),
        place("bash test", "[[ @ == @ ]] && printf '%s' same", |_| "same".to_string()),
        place("bash test of a string", "[[ -n @ || -z @ ]] && printf '%s' @", same),
        place("array", "arr=(@); printf '%s' \"${arr[*]}\"", same),
        place("here-string", "cat <<<@", |v| format!("{v}\n")),
        place("ansi quotes before", "printf '%s' $'a\\tb'@", |v| format!("a\tb{v}")),
        place("locale quotes", "printf '%s' $\"@\"", same),
        place("extended glob before", "printf '%s' @ !(*)", same),
        // Through a backtick expression of the jigfile, which is a script
        // of its own; jig takes one trailing newline off its output.
        place("backtick expression", "printf '%s' {{`printf '%s' \"{{v}}\"`}}", |v| {
            v.strip_suffix('\n').map(|rest| rest.strip_suffix('\r').unwrap_or(rest)).unwrap_or(v).to_string()
        }),
        place("backtick expression, word", "printf '%s' {{`printf '%s' {{v}}`}}", |v| {
            v.strip_suffix('\n').map(|rest| rest.strip_suffix('\r').unwrap_or(rest)).unwrap_or(v).to_string()
        }),
    ]
}

/// Places that only some shells have.
fn supports(shell: &str, place: &Place) -> bool {
    match place.name.as_str() {
        "process substitution"
        | "bash test"
        | "bash test of a string"
        | "array"
        | "here-string"
        | "ansi quotes before" => matches!(shell, "bash" | "zsh"),
        // Where there are no translated strings, the `$` is printed too.
        "locale quotes" => shell == "bash",
        // `!(...)` is a pattern only with bash's extglob; elsewhere it is a syntax error.
        "extended glob before" => false,
        // With an empty value the word is `""=1`, and zsh applies its
        // `=command` expansion to the script's own `=1`. Nothing of the
        // value is involved, but the output differs.
        "as an argument that looks like an assignment" => shell != "zsh",
        _ => true,
    }
}

// ---- running ---------------------------------------------------------------

/// Separates the outputs of the values of one batch. No value contains it.
const SEPARATOR: char = '\u{1e}';

/// How many values one script handles.
const BATCH: usize = 40;

/// A jigfile whose recipe `t` prints, for each of its parameters `v0`,
/// `v1`, ..., what `template` makes of it.
fn jigfile(shell_setting: &str, templates: &[&str]) -> String {
    let mut source = format!("set shell := {shell_setting}\n\nt(");
    for index in 0..templates.len() {
        source.push_str(&format!("--v{index}: string = \"\", "));
    }
    source.push_str("):\n");
    for (index, template) in templates.iter().enumerate() {
        let interpolation = format!("{{{{v{index}}}}}");
        let line = template.replace("{{v}}", &interpolation).replace('@', &interpolation);
        for part in line.split('\n') {
            source.push_str("    ");
            source.push_str(part);
            source.push('\n');
        }
        source.push_str("    printf '\\036'\n");
    }
    source
}

/// A template, a value for it and what the script then prints.
type Case<'a> = (&'a str, &'a str, String);

/// Run one batch and check both properties.
fn check_batch(shell: &str, shell_setting: &str, what: &str, cases: &[Case<'_>]) {
    let templates: Vec<&str> = cases.iter().map(|(template, _, _)| *template).collect();
    let source = jigfile(shell_setting, &templates);
    let fixture = project(&source);
    let project = fixture.load();
    let mut call = invocation("t");
    for (index, (_, value, _)) in cases.iter().enumerate() {
        call = call.arg(format!("v{index}"), *value);
    }
    let outcome = run_with(&project, call, &fixture.options(), true);
    let script = outcome.scripts().first().cloned().unwrap_or_default();
    let context = |index: usize| {
        let (template, value, _) = &cases[index];
        format!(
            "{shell}, {what}\ntemplate: {template}\nvalue: {value:?}\nscript:\n{script}\nstderr: {}",
            outcome.stderr()
        )
    };
    let stdout = outcome.stdout();
    let outputs: Vec<&str> = stdout.split(SEPARATOR).collect();
    for (index, (_, _, expected)) in cases.iter().enumerate() {
        let actual = outputs.get(index).copied().unwrap_or("<no output>");
        assert_eq!(actual, expected, "the script printed something other than the value\n{}", context(index));
    }
    assert_eq!(outputs.len(), cases.len() + 1, "{shell}, {what}: extra output: {:?}\n{script}", outputs.last());
    assert_eq!(outcome.status, StepStatus::Success, "{shell}, {what}\n{script}\nstderr: {}", outcome.stderr());
    assert_no_marker(&fixture.root, &format!("{shell}, {what}\n{script}"));
    // Nothing of a value is in the script.
    assert!(!script.contains("touch MARK"), "{shell}, {what}: a value is in the script\n{script}");
}

// ---- the differential tests ------------------------------------------------

/// Every place, every corpus value, every shell.
#[test]
fn hostile_values_are_data_in_every_place_and_every_shell() {
    let shells = shells();
    if shells.is_empty() {
        eprintln!("no POSIX shell available; skipping");
        return;
    }
    let corpus = corpus();
    let places = places();
    std::thread::scope(|scope| {
        for (shell, setting) in &shells {
            let (corpus, places) = (&corpus, &places);
            // (The places hold closures, which do not cross threads: each
            // thread works out what it expects first.)
            let batches: Vec<(String, Vec<Case<'_>>)> = places
                .iter()
                .filter(|place| supports(shell, place))
                .flat_map(|place| {
                    corpus.chunks(BATCH).map(move |values| {
                        let cases = values
                            .iter()
                            .map(|value| (place.template.as_str(), value.as_str(), (place.expected)(value)))
                            .collect();
                        (place.name.clone(), cases)
                    })
                })
                .collect();
            scope.spawn(move || {
                for (name, cases) in &batches {
                    check_batch(shell, setting, name, cases);
                }
            });
        }
    });
}

/// Lists: one word per item as words, one text everywhere else.
#[test]
fn hostile_lists_in_every_shell() {
    let shells = shells();
    // (Each list is written many times into one script: leave the long value out.)
    let corpus: Vec<String> = corpus().into_iter().filter(|value| value.len() < 2000).collect();
    for (shell, setting) in &shells {
        let source = concat!(
            "set shell := SETTING\n",
            "t(--l: [string] = []):\n",
            "    for w in {{l}}; do printf '<%s>' \"$w\"; done\n",
            "    printf '\\036%s\\036' \"{{l}}\"\n",
            "    printf '%s\\036' '{{l}}'\n",
            "    set -- {{--l}}; printf '<%s>' \"$@\"\n",
            "    x={{l}}; printf '\\036%s\\036' \"$x\"\n",
            "    set -- pre{{l}}post; printf '<%s>' \"$@\"\n",
            "    printf '\\036%s\\036' \"${JIG_TEST_UNSET:-{{l}}}\"\n",
            "    y=${JIG_TEST_UNSET:-{{l}}}; printf '%s\\036' \"$y\"\n",
            "    cat <<EOF\n",
            "    {{l}}\n",
            "    EOF\n",
        )
        .replace("SETTING", setting);
        let fixture = project(&source);
        let project = fixture.load();
        for items in corpus.chunks(7).chain([&[][..], &[String::new()][..], &["one".to_string()][..]]) {
            let list = Value::List(items.iter().map(|item| Value::from(item.as_str())).collect());
            let outcome = run_with(&project, invocation("t").arg("l", list), &fixture.options(), true);
            let joined = items.join(" ");
            let words: String = items.iter().map(|item| format!("<{item}>")).collect();
            let forwarded: String = items.iter().map(|item| format!("<--l><{item}>")).collect();
            // With nothing to set, `set --` clears the arguments and
            // `printf '<%s>'` prints its format once, with nothing in it.
            let glued = match items {
                [] => "<prepost>".to_string(),
                [only] => format!("<pre{only}post>"),
                [first, middle @ .., last] => {
                    let middle: String = middle.iter().map(|item| format!("<{item}>")).collect();
                    format!("<pre{first}>{middle}<{last}post>")
                }
            };
            let expected = format!(
                "{words}{SEPARATOR}{joined}{SEPARATOR}{joined}{SEPARATOR}{}{SEPARATOR}{joined}{SEPARATOR}{glued}\
                 {SEPARATOR}{joined}{SEPARATOR}{joined}{SEPARATOR}{joined}\n",
                if items.is_empty() { "<>".to_string() } else { forwarded },
            );
            let script = outcome.scripts().first().cloned().unwrap_or_default();
            assert_eq!(outcome.stdout(), expected, "{shell}: {items:?}\n{script}\n{}", outcome.stderr());
            assert_eq!(outcome.status, StepStatus::Success, "{shell}: {items:?}\n{script}");
            assert_no_marker(&fixture.root, &format!("{shell}: {items:?}\n{script}"));
        }
    }
}

/// Random templates built from the supported places, with random values.
#[test]
fn random_templates_with_random_values() {
    let shells = shells();
    if shells.is_empty() {
        return;
    }
    let mut random = Random(0x9e3779b97f4a7c15);
    // (template, value, expected), generated once and run in every shell.
    let mut cases: Vec<(String, String, String)> = Vec::new();
    for _ in 0..3000 {
        let value = random.hostile();
        let (template, expected) = random_template(&mut random, &value, 0);
        cases.push((format!("printf '%s' {template}"), value, expected));
    }
    // The corpus as well, each value in one random template.
    for value in corpus() {
        let (template, expected) = random_template(&mut random, &value, 0);
        cases.push((format!("printf '%s' {template}"), value, expected));
    }
    std::thread::scope(|scope| {
        for (shell, setting) in &shells {
            let cases = &cases;
            scope.spawn(move || {
                for batch in cases.chunks(BATCH) {
                    let batch: Vec<(&str, &str, String)> = batch
                        .iter()
                        .map(|(template, value, expected)| (template.as_str(), value.as_str(), expected.clone()))
                        .collect();
                    check_batch(shell, setting, "random templates", &batch);
                }
            });
        }
    });
}

/// A word of a script that contains the interpolation `@` once, nested at
/// random in the supported places, and the text that word stands for.
fn random_template(random: &mut Random, value: &str, depth: usize) -> (String, String) {
    const SAFE: [&str; 6] = ["", "a", "x-1", "./p/", "k:", "_"];
    const QUOTED: [&str; 7] = ["", "a ", " b", "it is ", "; ", "# ", "* "];
    let choice = if depth >= 3 { random.below(3) } else { random.below(9) };
    match choice {
        // Unquoted, possibly glued to safe text.
        0 => {
            let (before, after) = (*random.pick(&SAFE), *random.pick(&SAFE));
            (format!("{before}@{after}"), format!("{before}{value}{after}"))
        }
        // Inside double quotes.
        1 => {
            let (before, after) = (*random.pick(&QUOTED), *random.pick(&QUOTED));
            (format!("\"{before}@{after}\""), format!("{before}{value}{after}"))
        }
        // Inside single quotes.
        2 => {
            let (before, after) = (*random.pick(&QUOTED), *random.pick(&QUOTED));
            (format!("'{before}@{after}'"), format!("{before}{value}{after}"))
        }
        // Inside a command substitution inside double quotes.
        3 => {
            let (inner, text) = random_template(random, value, depth + 1);
            let (before, after) = (*random.pick(&QUOTED), *random.pick(&QUOTED));
            (format!("\"{before}$(printf '%s' {inner}){after}\""), format!("{before}{}{after}", substituted(&text)))
        }
        // Two words of one command, joined by the inner `printf`.
        4 => {
            let (inner, text) = random_template(random, value, depth + 1);
            (format!("\"$(printf '%s%s' {inner} 'tail')\""), format!("{text}tail"))
        }
        // Through a subshell and a pipeline inside a substitution.
        5 => {
            let (inner, text) = random_template(random, value, depth + 1);
            (format!("\"$( (printf '%s' {inner}) | cat )\""), substituted(&text))
        }
        // The word of a default, inside double quotes.
        6 => {
            let (before, after) = (*random.pick(&SAFE), *random.pick(&SAFE));
            (format!("\"${{JIG_TEST_UNSET:-{before}@{after}}}\""), format!("{before}{value}{after}"))
        }
        // A command substitution as the word of a default.
        7 => {
            let (inner, text) = random_template(random, value, depth + 1);
            (format!("\"${{JIG_TEST_UNSET:-$(printf '%s' {inner})}}\""), substituted(&text))
        }
        // Through a here-document inside a substitution.
        _ => {
            let (before, after) = (*random.pick(&SAFE), *random.pick(&SAFE));
            (format!("\"$(cat <<EOF\n{before}@{after}\nEOF\n)\""), substituted(&format!("{before}{value}{after}\n")))
        }
    }
}

// ---- the same through `#!` -------------------------------------------------

#[test]
fn shebang_scripts_for_posix_shells_get_their_values_the_same_way() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(concat!(
        "t(v):\n",
        "    #!/bin/sh\n",
        "    printf '%s|' {{v}} \"{{v}}\" '{{v}}' \"$(printf '%s' {{v}})\" # {{v}}\n",
        "    cat <<EOF\n",
        "    {{v}}\n",
        "    EOF\n",
    ));
    let project = fixture.load();
    for value in corpus() {
        let outcome = run_with(&project, invocation("t").arg("v", value.as_str()), &fixture.options(), true);
        let expected = format!("{value}|{value}|{value}|{}|{value}\n", substituted(&value));
        assert_eq!(outcome.stdout(), expected, "{value:?}\n{}", outcome.scripts()[0]);
        assert_eq!(
            outcome.scripts()[0],
            "#!/bin/sh\nprintf '%s|' \"${__jig_v}\" \"${__jig_v}\" ''\"${__jig_v}\"'' \
             \"$(printf '%s' \"${__jig_v}\")\" # \"${__jig_v}\"\ncat <<EOF\n${__jig_v}\nEOF"
        );
        assert_no_marker(&fixture.root, &outcome.scripts()[0]);
    }
}

// ---- the project's own demo ------------------------------------------------

#[test]
fn the_demo_takes_hostile_arguments_as_text() {
    if !shells().iter().any(|(shell, _)| *shell == "bash") {
        eprintln!("bash not available; skipping");
        return;
    }
    // The three files exactly as they are, in a directory of their own:
    // should a value ever be executed, the marker must not land in the
    // repository.
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/demo");
    let read = |name: &str| std::fs::read_to_string(source.join(name)).unwrap();
    let (jigfile, db, containers) = (read("jigfile"), read("db.jig"), read("containers.jig"));
    let fixture = Fixture::new(&[("jigfile", &jigfile), ("db.jig", &db), ("containers.jig", &containers)]);
    let demo = fixture.root.clone();
    let project = fixture.load();
    assert!(project.warnings().is_empty());
    let run = |call: Invocation| {
        let outcome = run_with(&project, call, &fixture.options(), true);
        outcome.assert_success();
        outcome.stdout()
    };
    let hostile = "$(touch MARK)";
    assert_eq!(
        run(invocation("db migrate").arg("target", hostile)),
        "migrating postgres://localhost/demo to $(touch MARK) (dev)\n"
    );
    assert_no_marker(&fixture.root, "db migrate '$(touch MARK)'");
    assert_eq!(
        run(invocation("db migrate").arg("target", "`touch MARK` \"; touch MARK; \"")),
        "migrating postgres://localhost/demo to `touch MARK` \"; touch MARK; \" (dev)\n"
    );
    assert_eq!(
        run(invocation("docker build").arg("tag", "x\"; touch MARK; \"")),
        "docker build -t registry.example.com/demo:x\"; touch MARK; \"\n"
    );
    assert_eq!(
        run(invocation("docker push").arg("tag", hostile)),
        "docker build -t registry.example.com/demo:$(touch MARK)\ndocker push registry.example.com/demo:$(touch MARK)\n"
    );
    let files = Value::List(vec![hostile.into(), "'; touch MARK; '".into()]);
    let outcome = run_with(&project, invocation("fmt").arg("files", files), &fixture.options_in(&demo), true);
    outcome.assert_success();
    assert_eq!(outcome.stdout(), "formatting $(touch MARK) '; touch MARK; '\n");
    assert_eq!(run(invocation("greet").arg("name", hostile)), "hello $(touch MARK)\n");
    assert_no_marker(&fixture.root, "demo");
    // The value is in a variable, not in the script.
    let outcome = run_with(&project, invocation("db migrate").arg("target", hostile), &fixture.options(), true);
    let script = outcome.scripts().pop().unwrap();
    assert!(script.contains("${__jig_target}") && !script.contains("touch"), "{script}");
    assert!(outcome.values().pop().unwrap().contains(&("__jig_target".to_string(), hostile.to_string())));
}

// ---- what is written into a script, and what is passed with it ---------------

#[test]
fn what_is_written_for_each_place() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(concat!(
        "r(v = \"\", --l: [string] = [], --n: int = 2, --flag):\n",
        "    : {{v}} pre{{v}} --o={{v}} \"{{v}}\" '{{v}}' {{l}} pre{{l}} x={{l}} \"{{l}}\" {{n}}>out $HOME{{n}} \\\n",
        "      {{--flag}} x{{--flag}} {{--n}} {{--l}} ${u:-{{v}}} \"${u:-{{l}}}\" # {{v}}\n",
    ));
    let project = fixture.load();
    let script = |call: Invocation| run_with(&project, call, &fixture.options(), true).scripts().remove(0);
    // Nothing, where nothing stands alone; an empty word where it is glued.
    assert_eq!(
        script(invocation("r")),
        ": \"${__jig_v}\" pre\"${__jig_v}\" --o=\"${__jig_v}\" \"${__jig_v}\" ''\"${__jig_v}\"''  pre'' \
         x=\"${__jig_l}\" \"${__jig_l}\" \"${__jig_n}\">out $HOME\"${__jig_n}\" \\\n   x'' --n \"${__jig_n}\"  \
         ${u:-\"${__jig_v}\"} \"${u:-${__jig_l}}\" # \"${__jig_v}\""
    );
    let list = Value::List(vec!["p".into(), "q r".into()]);
    let call = |value: &str| invocation("r").arg("v", value).arg("l", list.clone()).arg("flag", true);
    // A list is one word per item, but a single text in an assignment and in quotes.
    let with_list = ": \"${__jig_v}\" pre\"${__jig_v}\" --o=\"${__jig_v}\" \"${__jig_v}\" ''\"${__jig_v}\"'' \
                     \"${__jig_l_1}\" \"${__jig_l_2}\" pre\"${__jig_l_1}\" \"${__jig_l_2}\" x=\"${__jig_l}\" \
                     \"${__jig_l}\" \"${__jig_n}\">out $HOME\"${__jig_n}\" \\\n  --flag x--flag --n \"${__jig_n}\" \
                     --l \"${__jig_l_1}\" --l \"${__jig_l_2}\" ${u:-\"${__jig_v}\"} \"${u:-${__jig_l}}\" \
                     # \"${__jig_v}\"";
    assert_eq!(script(call("a")), with_list);
    // The script does not depend on what a value is: safe-looking or not,
    // reserved word or not, it is written the same.
    for value in ["", "=ls", "a=b", "%self", "if", "done", "-n", "$(touch MARK)", "it's", "a\nb", "2"] {
        assert_eq!(script(call(value)), with_list, "{value:?}");
    }
    assert_no_marker(&fixture.root, "");
}

#[test]
fn the_values_of_a_step_are_reported_in_order_of_first_use() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(concat!(
        "host := \"admin@server\"\n",
        "unused := \"never interpolated\"\n",
        "deploy(target, --tag: [string] = [], --jobs: int = 2, --verbose, --dry-run, --note: string = \"\"): (prepare target)\n",
        "    printf '%s\\n' {{host}} {{target}} {{--tag}} {{--jobs}} {{--verbose}} {{--dry-run}} {{--note}} \\\n",
        "      \"{{tag}}\" {{uppercase(target)}} {{host}} {{{jobs}}} {{target + \"!\"}} {{tag}}\n",
        "prepare(what):\n",
        "    : {{what}}\n",
        "nothing:\n",
        "    : static\n",
    ));
    let project = fixture.load();
    let tags = Value::List(vec!["v1".into(), "it's $(touch MARK)".into()]);
    let call = invocation("deploy").arg("target", "prod env").arg("tag", tags).arg("dry-run", true);
    let outcome = run_with(&project, call.clone(), &fixture.options(), true);
    outcome.assert_success();
    let pairs = |values: &[(String, String)]| -> Vec<String> {
        values.iter().map(|(name, value)| format!("{name}={value}")).collect()
    };
    let values = outcome.values();
    assert_eq!(values.len(), 2, "one list for each step");
    // The dependency's step has its own.
    assert_eq!(pairs(&values[0]), ["__jig_what=prod env"]);
    let expected = [
        "__jig_host=admin@server",
        "__jig_target=prod env",
        "__jig_tag_1=v1",
        "__jig_tag_2=it's $(touch MARK)",
        "__jig_jobs=2",
        // (`--verbose` is off and `--dry-run` is its own text: no variable.
        // `--note` is empty: nothing is forwarded.)
        "__jig_tag=v1 it's $(touch MARK)",
        "__jig_1=PROD ENV",
        // (`{{{jobs}}}` is inserted: no variable.)
        "__jig_2=prod env!",
    ];
    assert_eq!(pairs(&values[1]), expected);
    assert_eq!(
        outcome.scripts()[1],
        "printf '%s\\n' \"${__jig_host}\" \"${__jig_target}\" --tag \"${__jig_tag_1}\" --tag \"${__jig_tag_2}\" \
         --jobs \"${__jig_jobs}\"  --dry-run  \\\n  \"${__jig_tag}\" \"${__jig_1}\" \"${__jig_host}\" 2 \
         \"${__jig_2}\" \"${__jig_tag_1}\" \"${__jig_tag_2}\""
    );
    // And the script was given exactly those.
    assert_eq!(
        outcome.stdout(),
        "admin@server\nprod env\n--tag\nv1\n--tag\nit's $(touch MARK)\n--jobs\n2\n--dry-run\n\
         v1 it's $(touch MARK)\nPROD ENV\nadmin@server\n2\nprod env!\nv1\nit's $(touch MARK)\n"
    );
    assert_no_marker(&fixture.root, "");

    // A dry run reports the same scripts and the same values.
    let mut options = fixture.options();
    options.dry_run = true;
    let dry = run_with(&project, call, &options, true);
    dry.assert_success();
    assert_eq!(dry.scripts(), outcome.scripts());
    assert_eq!(dry.values(), outcome.values());
    assert_eq!(dry.stdout(), "");

    // A script without interpolations has none.
    let outcome = run_with(&project, invocation("nothing"), &fixture.options(), true);
    assert_eq!(outcome.values(), [vec![]]);
    // The events carry them as the model says.
    let event = serde_json::to_value(&dry.events[0]).unwrap();
    assert_eq!(event["values"][0]["name"], "__jig_what");
    assert_eq!(event["values"][0]["value"], "prod env");
}

#[test]
fn a_script_sees_only_its_own_values() {
    if common::skip_without_sh() {
        return;
    }
    // Nothing is left over from a dependency, from a backtick command or
    // from the variables that jig itself was started with.
    let fixture = project(concat!(
        "inner := `printf '%s' {{\"from a backtick\"}}; env | grep -c '^__jig_'`\n",
        "r(a, b = \"\"): (dep \"for the dependency\")\n",
        "    : {{a}} {{inner}}\n",
        "    env | grep '^__jig_' | sort\n",
        "dep(d):\n",
        "    : {{d}}\n",
    ));
    let outcome = fixture.run_invocation(invocation("r").arg("a", "x"));
    outcome.assert_success();
    assert_eq!(outcome.stdout(), "__jig_a=x\n__jig_inner=from a backtick1\n");
}

#[test]
fn a_secret_never_lands_in_the_values() {
    if common::skip_without_sh() {
        return;
    }
    const SECRET: &str = "hunter2-very-secret";
    // A secret cannot be interpolated in any way...
    for body in [
        "echo {{token}}",
        "echo \"{{token}}\"",
        "echo {{--token}}",
        "echo {{uppercase(token)}}",
        "echo {{`echo {{token}}`}}",
        "cat <<EOF\n    {{token}}\n    EOF",
        "echo ${x:-{{token}}}",
    ] {
        let problems = project(&format!("r(--token: secret, --pins: [secret] = []):\n    {body}\n")).load_err();
        assert!(problems.errors()[0].contains("secret parameter `token`"), "{body}: {:?}", problems.errors());
    }
    // ...so that what is reported of a step never holds one, while the
    // script still gets it through its own variable.
    let fixture = project(concat!(
        "set export\n",
        "plain := \"plain value\"\n",
        "r(user, --token: secret, --pins: [secret] = [], --level: string = \"info\"):\n",
        "    printf '%s|%s|%s|%s|%s\\n' {{user}} {{--level}} \"{{plain}}\" \"${#token}\"\n",
        "    env | grep -c '^__jig_'\n",
        "    env | grep '^__jig_' | grep -c -e \"$token\" -e pin || true\n",
    ));
    let pins = Value::List(vec!["1111-pin".into(), "2222-pin".into()]);
    let call = invocation("r").arg("user", "me").arg("token", SECRET).arg("pins", pins);
    let outcome = run_with(&fixture.load(), call, &fixture.options(), true);
    assert_eq!(outcome.stdout(), format!("me|--level|info|plain value|{}\n3\n0\n", SECRET.len()));
    let values = outcome.values();
    assert_eq!(
        values[0],
        [
            ("__jig_user".to_string(), "me".to_string()),
            ("__jig_level".to_string(), "info".to_string()),
            ("__jig_plain".to_string(), "plain value".to_string())
        ]
    );
    let everything = outcome.everything();
    for secret in [SECRET, "1111-pin", "2222-pin"] {
        assert!(!everything.contains(secret), "a secret leaked into: {everything}");
    }
}

#[test]
fn the_prefix_of_the_variables_is_reserved() {
    let displaced = "would replace one of the variables that carry interpolated values to a script (their names \
                     start with `__jig_`)";
    let problem = only_error("r(__jig_x):\n    echo \"$__jig_x\"\n");
    assert_eq!(problem.message, format!("parameter `__jig_x` {displaced}"));
    assert_eq!(problem.primary(), "__jig_x");
    // By the name it is exported under.
    let problem = only_error("r(--__jig-level: string = \"\"):\n    echo\n");
    assert_eq!(problem.message, format!("parameter `__jig-level` {displaced}"));
    let problem = only_error("export __jig_v := \"x\"\nr:\n    echo \"$__jig_v\"\n");
    assert_eq!(problem.message, format!("variable `__jig_v` {displaced}"));
    assert_eq!(problem.primary(), "__jig_v");
    let problem = only_error("set export\n__jig_1 := \"x\"\nr:\n    echo \"$__jig_1\"\n");
    assert_eq!(problem.message, format!("variable `__jig_1` {displaced}"));
    // Names that are not exported, or only look alike, are fine.
    let fixture = project(concat!(
        "__jig_v := \"private\"\n",
        "r(_jig_x = \"a\", jig_y = \"b\", __jigsaw = \"c\"):\n",
        "    printf '%s %s %s %s' {{__jig_v}} {{_jig_x}} {{jig_y}} {{__jigsaw}}\n",
    ));
    let project = fixture.load();
    if common::skip_without_sh() {
        return;
    }
    let outcome = run_with(&project, invocation("r"), &fixture.options(), true);
    outcome.assert_success();
    assert_eq!(outcome.stdout(), "private a b c");
    assert_eq!(
        outcome.values()[0].iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(),
        ["__jig___jig_v", "__jig__jig_x", "__jig_jig_y", "__jig___jigsaw"]
    );
}

#[test]
fn names_are_mangled_and_never_collide() {
    if common::skip_without_sh() {
        return;
    }
    // (Two parameters cannot both be exported as `$dry_run`, but a
    // parameter and a variable of the module can have such names.)
    let fixture = project(concat!(
        "dry_run := \"B\"\n",
        "r(dry-run = \"A\", tag_1 = \"C\", tag-2 = \"D\", --tag: [string] = [\"x\", \"y\"]):\n",
        "    printf '%s,' {{dry-run}} {{dry_run}} {{dry-run}} {{dry_run}} {{tag_1}} {{tag}} {{tag-2}} \\\n",
        "      {{\"lit\"}} {{dry-run + dry_run}} \"{{tag}}\"\n",
    ));
    let outcome = fixture.run("r");
    outcome.assert_success();
    assert_eq!(outcome.stdout(), "A,B,A,B,C,x,y,D,lit,AB,x y,");
    assert_eq!(
        outcome.scripts()[0],
        "printf '%s,' \"${__jig_dry_run}\" \"${__jig_1}\" \"${__jig_dry_run}\" \"${__jig_1}\" \"${__jig_tag_1}\" \
         \"${__jig_2_1}\" \"${__jig_2_2}\" \"${__jig_tag_2}\" \\\n  \"${__jig_3}\" \"${__jig_4}\" \"${__jig_2}\""
    );
    let values = outcome.values().remove(0);
    let names: Vec<&str> = values.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        // `dry_run` would be `__jig_dry_run` too, and the items of `tag`
        // would be `__jig_tag_1` and `__jig_tag_2`: they are numbered.
        [
            "__jig_dry_run",
            "__jig_1",
            "__jig_tag_1",
            "__jig_2_1",
            "__jig_2_2",
            "__jig_tag_2",
            "__jig_3",
            "__jig_4",
            "__jig_2"
        ]
    );
    let unique: std::collections::HashSet<&str> = names.iter().copied().collect();
    assert_eq!(unique.len(), names.len());
}

#[test]
fn reassigning_a_parameter_does_not_change_its_interpolation() {
    if common::skip_without_sh() {
        return;
    }
    // `{{name}}` reads a variable of its own, not the one the parameter
    // is exported as.
    let fixture = project(concat!(
        "r(name, --count: int = 1):\n",
        "    name=changed; count=7; unset name; name=again\n",
        "    printf '%s|%s|%s|%s' {{name}} \"$name\" {{count}} \"$count\"\n",
    ));
    let outcome = fixture.run_invocation(invocation("r").arg("name", "original"));
    outcome.assert_success();
    assert_eq!(outcome.stdout(), "original|again|1|7");
}

#[test]
fn a_value_too_large_for_the_environment_is_named() {
    if common::skip_without_sh() || !cfg!(target_os = "linux") {
        return;
    }
    let fixture = project(concat!(
        "big := `printf '%0200000d' 0`\n",
        "interpolated(target = \"t\"):\n",
        "    printf '%s' {{target}} {{big}} | wc -c\n",
        "expression:\n",
        "    printf '%s' {{big + \"!\"}} | wc -c\n",
        "parameter(payload):\n",
        "    printf '%s' \"$payload\" | wc -c\n",
        "backtick:\n",
        "    echo {{`printf '%s' {{big}} | wc -c`}}\n",
        "small(payload):\n",
        "    printf '%s' {{payload}} | wc -c\n",
    ));
    let project = fixture.load();
    let error = |call: Invocation| run_with(&project, call, &fixture.options(), true).error().to_string();
    let predicate =
        "is too large to pass to a script: it is 195 KiB, and the system takes at most 128 KiB in one value";
    assert_eq!(error(invocation("interpolated")), format!("the value of `{{{{big}}}}` {predicate}"));
    assert_eq!(error(invocation("expression")), format!("the value of `{{{{big + \"!\"}}}}` {predicate}"));
    let payload = "x".repeat(200_000);
    assert_eq!(
        error(invocation("parameter").arg("payload", payload.as_str())),
        format!("the value of parameter `payload` {predicate}")
    );
    let message = error(invocation("backtick"));
    assert!(
        message.ends_with(
            ": this value is too large to pass to a command: it is 195 KiB, and the system takes at most 128 KiB \
             in one value"
        ),
        "{message}"
    );
    assert!(message.starts_with("jigfile:9:"), "{message}");
    // What fits is passed, whichever way.
    let payload = "x".repeat(120_000);
    let outcome = run_with(&project, invocation("small").arg("payload", payload.as_str()), &fixture.options(), true);
    outcome.assert_success();
    assert_eq!(outcome.stdout().trim(), "120000");
}

// ---- places where an interpolation is refused -------------------------------

/// The message, labelled text and help of the one error of a body.
fn refused(body: &str) -> (String, String, String) {
    let source = format!("r(x = \"\", --flag, --level: string = \"\"):\n{}", indent(body));
    let problem = only_error(&source);
    (problem.message.clone(), problem.primary().to_string(), problem.help().to_string())
}

fn indent(body: &str) -> String {
    body.lines().map(|line| format!("    {line}\n")).collect()
}

/// The bodies load, with `x` interpolated in them.
fn accepted(bodies: &[&str]) {
    for body in bodies {
        let source = format!("r(x = \"\", --flag, --level: string = \"\"):\n{}", indent(body));
        if let Err(error) = project(&source).try_load() {
            panic!("{body} should load:\n{}", common::render(&error.sources, &error.diagnostics));
        }
    }
}

const ARITHMETIC: &str = "`{{x}}` is inside an arithmetic expression, where the shell would evaluate the value as \
                          an expression (which can run commands)";
const SUBSCRIPT: &str = "`{{x}}` is inside the `[...]` of an array element, which shells evaluate as an arithmetic \
                         expression (which can run commands)";
const ARITHMETIC_TEST: &str = "`{{x}}` is an operand of `-eq`, `-lt`, `-t` or the like in `[[ ... ]]`, which \
                               shells evaluate as an arithmetic expression (which can run commands)";
const INTEGER: &str = "give the parameter the type `int`, which jig checks, and use its environment variable there";
const TAKES_AN_INTEGER: &str = "an interpolation that is an integer by its type is accepted here: give the parameter \
                                the type `int` (an `int` parameter, an integer literal, `len(...)`, and sums and \
                                variables made of those are integers)";
const EXPANSION: &str = "`{{x}}` is inside `${...}`, where the shell may evaluate it as an expression";
const PATTERN: &str = "`{{x}}` is inside the parentheses of a glob pattern, which shells read by rules of their \
                       own (zsh runs commands named there)";

#[test]
fn refused_where_the_shell_evaluates_what_a_variable_holds() {
    // In each of these places the shell evaluates a number. Where the
    // interpolation stands there as a number of its own, one that is an
    // integer by its type is accepted (see tests/integers.rs), and the help
    // says so; `x` here is a string.
    let check = |bodies: &[(&str, bool)], expected: &str, otherwise: &str| {
        for (body, takes_an_integer) in bodies {
            let (message, label, help) = refused(body);
            assert_eq!(message, expected, "{body}");
            assert_eq!(label, "{{x}}", "{body}");
            assert_eq!(help, if *takes_an_integer { TAKES_AN_INTEGER } else { otherwise }, "{body}");
        }
    };
    // Arithmetic: `$((...))`, `((...))`, the `for ((...))` loop and the
    // arguments of `let`.
    check(
        &[
            ("echo $(( {{x}} + 1 ))", true),
            ("echo \"$(( {{x}} + 1 ))\"", true),
            ("echo $(( \"{{x}}\" ))", true),
            ("(( n = {{x}} ))", true),
            ("!(({{x}}))", true),
            ("for ((i = 0; i < {{x}}; i++)); do :; done", true),
            ("echo $(( ${y:-{{x}}} ))", true),
            ("cat <<EOF\n$(( {{x}} ))\nEOF", true),
            ("let {{x}}", true),
            ("let n={{x}}", true),
            ("let \"n = {{x}} + 1\"", true),
            // Not an operand of its own, or something to assign to.
            ("echo $(( 2{{x}} ))", false),
            ("echo $(( n{{x}} ))", false),
            ("echo $(( 16#{{x}} ))", false),
            ("echo $(( {{x}}++ ))", false),
            ("echo $((5--{{x}}))", false),
            ("(( {{x}} = 1 ))", false),
            ("(( {{x}} += 1 ))", false),
        ],
        ARITHMETIC,
        &format!("{INTEGER}, as in `$((count + 1))`"),
    );
    // An array subscript, and the keys of an array assignment.
    check(
        &[
            ("arr[{{x}}]=1", true),
            ("echo $arr[{{x}}]", true),
            ("echo \"$arr[{{x}}]\"", true),
            ("arr=([{{x}}]=v)", true),
            ("declare -a arr=([{{x}}]=v)", true),
            // Not the whole subscript, or quoted in it.
            ("arr[1+{{x}}]=1", false),
            ("arr['{{x}}']=1", false),
            ("arr[\"{{x}}\"]=1", false),
            ("arr[${y:-{{x}}}]=1", false),
            ("arr=(a [\"{{x}}\"]=v)", false),
        ],
        SUBSCRIPT,
        &format!("{INTEGER}, as in `name[$index]`"),
    );
    // The operands of arithmetic tests in `[[ ... ]]`.
    check(
        &[
            ("[[ {{x}} -eq 1 ]]", true),
            ("[[ 1 -lt {{x}} ]]", true),
            ("[[ -t {{x}} ]]", true),
            // (Parentheses group tests: they hide nothing.)
            ("[[ ( {{x}} -eq 1 ) ]]", true),
            ("[[ ! (1 -lt {{x}}) || a == b ]]", true),
            // Not a word of its own.
            ("[[ \"{{x}}\" -ge 0 ]] && echo big", false),
            ("[[ 1 -ne '{{x}}' ]]", false),
            ("[[ 1{{x}} -le 5 ]]", false),
            ("[[ 1 -gt ${y:-{{x}}} ]]", false),
            ("[[ $\"{{x}}\" -le 1 ]]", false),
        ],
        ARITHMETIC_TEST,
        &format!("{INTEGER}; to compare numbers, `[ ... ]` evaluates nothing"),
    );
    // The count of zsh's `repeat`.
    check(
        &[("repeat {{x}} echo hi", true), ("repeat \"{{x}}\"; do echo hi; done", false)],
        "`{{x}}` is the count of a `repeat` loop, which zsh evaluates as an arithmetic expression (which can run \
         commands)",
        &format!("{INTEGER}, as in `repeat $count`"),
    );
    // An assignment to a variable that the shell keeps as a number, or
    // that the script declares as one.
    check(
        &[
            ("RANDOM={{x}}", true),
            ("COLUMNS={{x}} ls", true),
            ("2>/dev/null RANDOM={{x}}", true),
            ("export LINES={{x}}", true),
            ("declare -i n={{x}}", true),
            ("typeset -i n=1 m={{x}}", true),
            ("integer n={{x}}", true),
            // Not all of the value.
            ("OPTIND=\"{{x}}\"", false),
            ("local -i n=\"{{x}}\"", false),
            ("declare -i n={{x}}+1", false),
            ("COLUMNS=1{{x}}", false),
        ],
        "`{{x}}` is assigned to a variable that shells keep as a number: they evaluate what is assigned as an \
         arithmetic expression (which can run commands)",
        &format!("{INTEGER}, as in `COLUMNS=$width`"),
    );
    // What `-v` tests is a name, and so is what a reference refers to:
    // no number is a sensible one.
    let (message, _, help) = refused("[[ -v {{x}} ]]");
    assert_eq!(
        message,
        "`{{x}}` is what `-v` tests in `[[ ... ]]`: the name of a variable, and shells evaluate a subscript in \
         such a name (which can run commands)"
    );
    assert_eq!(help, "write the name itself in the script");
    // An offset, a length, a pattern or a name in `${...}`.
    for body in [
        "echo ${HOME:{{x}}}",
        "echo \"${HOME:0:{{x}}}\"",
        "echo ${HOME#{{x}}}",
        "echo ${HOME%%{{x}}}",
        "echo ${HOME/{{x}}/y}",
        "echo ${HOME/y/{{x}}}",
        "echo ${arr[{{x}}]}",
        "echo ${!{{x}}}",
        "echo ${HOME:-${y:{{x}}}}",
    ] {
        let (message, _, help) = refused(body);
        assert_eq!(message, EXPANSION, "{body}");
        assert_eq!(
            help,
            format!(
                "an interpolation can be the word of a default, as in `${{name:-{{{{...}}}}}}`; for an offset or a \
                 length, {INTEGER}; for a pattern, assign the value to a shell variable first (`value={{{{...}}}}`) \
                 and use that"
            )
        );
    }
    // `${name:=word}` outside double quotes: the result is the variable,
    // split into words (and run, where a command starts).
    for body in [": ${NAME:={{x}}}", "${NAME={{x}}}", "echo ${NAME:=\"{{x}}\"}"] {
        let (message, _, help) = refused(body);
        assert_eq!(
            message,
            "`{{x}}` is in the word of a `${name:=...}` that is not inside double quotes, where the shell splits \
             what was assigned into words",
            "{body}"
        );
        assert_eq!(help, "put the expansion in double quotes, as in `: \"${name:={{...}}}\"`");
    }
    // The parentheses of a glob pattern: zsh runs what `(e:...:)` says.
    for body in ["ls *({{x}})", "ls !(a|{{x}})", "ls *(\"{{x}}\")", "ls *.c(e:{{x}}:)"] {
        let (message, ..) = refused(body);
        assert_eq!(message, PATTERN, "{body}");
    }
    // The name of a variable, for the commands that take names.
    for body in
        ["export {{x}}", "export {{x}}=1", "local \"{{x}}\"", "unset {{x}}", "declare -g {{x}}", "declare -n ref={{x}}"]
    {
        let (message, _, help) = refused(body);
        assert_eq!(
            message,
            "`{{x}}` is the name of a variable for `export`, `declare`, `unset` or the like, and shells evaluate a \
             subscript in such a name (which can run commands)",
            "{body}"
        );
        assert_eq!(help, "write the name itself in the script");
    }
    // Next to all of these, and in commands inside them, an interpolation
    // is a word like any other. `[` and `test` only compare.
    accepted(&[
        "[ {{x}} -eq 1 ] && [[ {{x}} == a* || -n {{x}} ]] && arr[1]={{x}}",
        "test {{x}} -gt 1",
        "arr[$(index-of {{x}})]=1",
        "echo $(( $(wc -c < {{x}}) + 1 )) \"${HOME:-$(ls {{x}})}\" \"$(ls {{x}})\"",
        "[[ $(count {{x}}) -eq 1 ]]",
        "ls *(.) {{x}}",
        "arr=(a {{x}} \"{{x}}\" [1]={{x}})",
        "[[ -f {{x}} && -n {{x}} ]]",
        ": \"${NAME:={{x}}}\" ${OTHER:-{{x}}} ${OTHER:+{{x}}}",
        "repeat 3 echo {{x}}",
        "let n=1; echo {{x}}",
        "env COLUMNS={{x}} RANDOM={{x}} ls",
        "export NAME={{x}} OTHER=\"{{x}}\"; local name={{x}}",
        "width={{x}} declare limit={{x}}; declare -r name={{x}}",
    ]);
}

/// What those refusals prevent. In each of these places the shell
/// evaluates what the variable holds, however the reference is quoted.
#[test]
fn the_evaluation_exploits() {
    let Some(bash) = shells().into_iter().find(|(shell, _)| *shell == "bash") else {
        eprintln!("bash not available; skipping");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let run = |script: &str| {
        std::process::Command::new(bash.0)
            .arg("-c")
            .arg(script)
            .env("__jig_x", "a[$(touch MARK)]")
            .current_dir(dir.path())
            .output()
            .unwrap();
        let marked = dir.path().join(MARK).exists();
        let _ = std::fs::remove_file(dir.path().join(MARK));
        marked
    };
    assert!(run("echo $(( \"${__jig_x}\" + 1 ))"), "arithmetic expansion");
    assert!(run("(( n = ${__jig_x} ))"), "arithmetic command");
    assert!(run("arr[\"${__jig_x}\"]=1"), "array subscript");
    assert!(run("[[ \"${__jig_x}\" -eq 1 ]]"), "arithmetic test");
    assert!(run("[[ -v \"${__jig_x}\" ]]"), "`-v`");
    assert!(run("[[ ( \"${__jig_x}\" -eq 1 ) ]]"), "arithmetic test in parentheses");
    assert!(run("echo \"${HOME:${__jig_x}}\""), "offset of a substring");
    assert!(run("arr=([\"${__jig_x}\"]=v)"), "key of an array assignment");
    assert!(run("RANDOM=\"${__jig_x}\""), "assignment to a number");
    assert!(run("declare -i n=\"${__jig_x}\""), "assignment to a declared number");
    assert!(run("let \"n = ${__jig_x}\""), "`let`");
    // Where jig writes a reference, nothing is evaluated.
    assert!(!run("[ \"${__jig_x}\" -eq 1 ]"));
    assert!(!run(
        "echo \"${__jig_x}\" \"a ${__jig_x} b\" 'a '\"${__jig_x}\"' b' ${u:-\"${__jig_x}\"} # \"${__jig_x}\""
    ));
    assert!(!run("cat <<EOF\n${__jig_x}\nEOF\n"));
}

/// What jig cannot refuse: a command that evaluates its own arguments.
/// `eval` and `sh -c` are the obvious ones; in bash, the commands that take
/// the *name* of a variable evaluate a subscript in it. A value passed to
/// such a command is run by that command, however it gets there.
#[test]
fn commands_that_evaluate_their_arguments() {
    let Some((bash, setting)) = shells().into_iter().find(|(shell, _)| *shell == "bash") else {
        eprintln!("bash not available; skipping");
        return;
    };
    let _ = bash;
    for (body, value) in [
        ("eval {{v}}", "touch MARK"),
        ("sh -c {{v}}", "touch MARK"),
        ("read -r {{v}} </dev/null", "a[$(touch MARK)]"),
        ("printf -v {{v}} x", "a[$(touch MARK)]"),
        ("test -v {{v}}", "a[$(touch MARK)]"),
        ("trap {{v}} EXIT", "touch MARK"),
        // The same when the script itself moves the value there, through a
        // variable of its own.
        ("n={{v}}; [[ $n -le 5 ]]", "a[$(touch MARK)]"),
        ("n={{v}}; : $(( n + 1 ))", "a[$(touch MARK)]"),
        ("declare -i n; n={{v}}", "a[$(touch MARK)]"),
    ] {
        let fixture = project(&format!("set shell := {setting}\nt(v):\n    {body}\n"));
        let outcome = fixture.run_invocation(invocation("t").arg("v", value));
        assert!(
            fixture.root.join(MARK).exists(),
            "{body}: expected the command to run its argument\n{}",
            outcome.stderr()
        );
    }
}

#[test]
fn refused_where_a_reference_would_not_expand() {
    // A here-document with a quoted delimiter.
    for body in [
        "cat <<'EOF'\nhello {{x}}\nEOF",
        "cat <<\"EOF\"\nhello {{x}}\nEOF",
        "cat <<\\EOF\nhello {{x}}\nEOF",
        "cat <<-'EOF'\n\thello {{x}}\n\tEOF",
    ] {
        let (message, label, help) = refused(body);
        assert_eq!(
            message, "`{{x}}` is inside a here-document with a quoted delimiter, where the shell expands nothing",
            "{body}"
        );
        assert_eq!(label, "{{x}}");
        assert!(help.starts_with("leave the delimiter unquoted (`<<EOF`)"), "{help}");
    }
    // `$'...'`.
    let (message, _, help) = refused("echo $'a {{x}}'");
    assert_eq!(message, "`{{x}}` is inside `$'...'`, where the shell expands nothing");
    assert!(help.contains("ordinary quotes"), "{help}");
    // After a backslash.
    let (message, label, help) = refused("echo \\{{x}}");
    assert_eq!(message, "`{{x}}` is directly after a backslash, which would keep the shell from expanding it");
    assert_eq!(label, "{{x}}");
    assert!(help.starts_with("remove the backslash"), "{help}");
    for body in ["echo \"path\\{{x}}\"", "cat <<EOF\n\\{{x}}\nEOF"] {
        assert!(refused(body).0.contains("directly after a backslash"), "{body}");
    }
    // After `$`.
    let (message, _, help) = refused("echo ${{x}}");
    assert_eq!(message, "`{{x}}` is directly after `$`, which would be read together with it");
    assert_eq!(help, "if a literal `$` is meant, write `\\$`");
    for body in ["echo \"cost: ${{x}}\"", "cat <<EOF\n${{x}}\nEOF"] {
        assert!(refused(body).0.contains("directly after `$`"), "{body}");
    }
    // After `$$`, `$#` and the like, shells differ on where the parameter
    // ends: zsh reads `$#` and the `$` of the reference as one.
    for parameter in ["$$", "$#", "$?"] {
        let (message, _, help) = refused(&format!("echo {parameter}{{{{x}}}}"));
        assert_eq!(
            message,
            "`{{x}}` is directly after a special parameter (`$$`, `$#`, `$?`, ...), and shells do not agree on \
             where such a parameter ends"
        );
        assert!(help.contains("${$}"), "{help}");
        assert!(refused(&format!("echo \"{parameter}{{{{x}}}}\"")).0.contains("special parameter"));
    }
    // Inside backquotes, which jig does not follow.
    for body in ["echo `ls {{x}}`", "echo \"`ls {{x}}`\"", "cat <<EOF\n`ls {{x}}`\nEOF"] {
        let (message, _, help) = refused(body);
        assert_eq!(message, "`{{x}}` is inside a `...` command substitution, which jig does not follow", "{body}");
        assert_eq!(help, "write the command substitution as `$(...)`");
    }
    // An escaped backslash or dollar is a character like any other, in
    // single quotes a backslash escapes nothing, and braces end a parameter.
    accepted(&[
        "echo \\\\{{x}} \"a\\\\{{x}}\" 'a\\{{x}}' 'a${{x}}'",
        "echo \\${{x}} \"\\${{x}}\" \"${HOME}{{x}}\" $HOME{{x}} \"$HOME/{{x}}\" \"$HOME{{x}}\"",
        "echo ${$}{{x}} \"${#}{{x}}\" $$ {{x}}",
        "cat <<EOF {{x}}\nhello {{x}} \\\\{{x}} \\${{x}}\nEOF\necho {{x}}",
        "echo $'a'{{x}}$'b'",
    ]);
}

/// After a backslash and inside `$'...'` or a quoted here-document, a
/// reference stays as it is written: no value, and nothing run either.
#[test]
fn what_a_reference_does_where_it_does_not_expand() {
    for (shell, _) in shells() {
        let dir = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(shell)
            .args(if shell == "zsh" { vec!["-f", "-c"] } else { vec!["-c"] })
            .arg("printf '%s|' \\\"${__jig_x}\\\" \"\\${__jig_x}\"; cat <<'EOF'\n${__jig_x}\nEOF\n")
            .env("__jig_x", "$(touch MARK)")
            .current_dir(dir.path())
            .output()
            .unwrap();
        // (Unquoted, the value is split into words everywhere but in zsh.)
        let unquoted = if shell == "zsh" { "\"$(touch MARK)\"|" } else { "\"$(touch|MARK)\"|" };
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            format!("{unquoted}${{__jig_x}}|${{__jig_x}}\n"),
            "{shell}"
        );
        assert_no_marker(dir.path(), shell);
    }
}

#[test]
fn refused_where_the_script_cannot_be_followed() {
    let unclear = |body: &str| {
        let (message, label, help) = refused(body);
        assert!(message.starts_with("`{{x}}` comes after "), "{body}: {message}");
        assert!(message.ends_with("where jig cannot tell how the shell reads the script"), "{body}: {message}");
        assert_eq!(label, "{{x}}");
        assert!(help.starts_with("simplify the script before this point"), "{help}");
        message
    };
    assert!(unclear("echo `echo 'a'`\necho {{x}}").contains("a `...` command substitution that contains quotes"));
    assert!(unclear("echo \"$(case a in a) echo;; esac)\"\necho {{x}}").contains("write it as `(pattern)`"));
    assert!(unclear("cat <<EOF\nline \\\nEOF\necho {{x}}").contains("a line ending in a backslash"));
    assert!(unclear("cat <<$END\nx\n$END\necho {{x}}").contains("delimiter"));
    assert!(unclear("echo $'it\\'s'\necho {{x}}").contains("`$'...'`"));
    assert!(unclear("echo \"${HOME:-'a'}\"\necho {{x}}").contains("`${...}`"));
    assert!(unclear("((echo a); echo b)\necho {{x}}").contains("`((`"));
    assert!(unclear("echo $[1 + {{x}}]").contains("`$[...]`"));
    assert!(unclear("echo ${ echo {{x}}; }").contains("`${ ...; }`"));
    // zsh reads `$$'...'` as `$` followed by a `$'...'` string.
    assert!(unclear("echo $$'x'\necho {{x}}").contains("`$$`"));
    // bash goes on after an array assignment that it cannot parse.
    assert!(unclear("x=(a;b); echo {{x}}").contains("an array assignment with an operator character in it"));
    // An expansion that a here-document leaves open.
    assert!(unclear("cat <<EOF\n$(echo\nEOF\necho {{x}}").contains("not closed within it"));
    assert!(unclear("x=$(cat <<EOF\n(\nEOF\n); echo {{x}}").contains("a here-document inside `$(...)`"));
    // What comes before the doubtful construct is unaffected.
    accepted(&["echo {{x}} \"{{x}}\"\necho `echo 'a'`", "x=(a \"b;c\" {{x}}); echo {{x}}"]);
}

#[test]
fn forwarding_is_only_for_word_position() {
    let (message, label, help) = refused("echo \"{{--flag}}\"");
    assert_eq!(
        message,
        "`{{--flag}}` forwards an option as separate words, which it cannot do inside double quotes or a \
         here-document"
    );
    assert_eq!(label, "{{--flag}}");
    assert_eq!(help, "put it where an argument of a command goes, outside any quotes");
    assert!(refused("echo '{{--flag}}'").0.ends_with("inside single quotes"));
    assert!(refused("echo # {{--flag}}").0.ends_with("inside a comment"));
    assert!(refused("cat <<EOF\n{{--flag}}\nEOF").0.ends_with("inside double quotes or a here-document"));
    // After `name=`, the second word would be run as a command.
    for body in ["FLAGS={{--level}} make", "export FLAGS={{--flag}}", "echo ${FLAGS:-{{--level}}}"] {
        assert!(refused(body).0.ends_with("which it cannot do in the value of an assignment"), "{body}");
    }
    assert_eq!(
        refused("echo \\{{--flag}}").0,
        "`{{--flag}}` is directly after a backslash, which would keep the shell from expanding it"
    );
    assert_eq!(refused("echo $(( 1 {{--flag}} ))").0, ARITHMETIC.replace("{{x}}", "{{--flag}}"));
    accepted(&["cmd {{--flag}} {{--level}} \"$(inner {{--flag}})\" --opt={{--level}}; arr=({{--level}})"]);
}

/// Why forwarding is refused in an assignment.
#[test]
fn the_word_after_an_assignment_is_a_command() {
    if common::skip_without_sh() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    std::process::Command::new("sh")
        .args(["-c", "FLAGS=--level \"${__jig_level}\" MARK"])
        .env("__jig_level", "touch")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(dir.path().join(MARK).exists());
}

#[test]
fn raw_interpolations_are_never_refused() {
    // `{{{expr}}}` is inserted as it is, wherever it is: that is its purpose.
    project(concat!(
        "r(x = \"\"):\n",
        "    cat <<'EOF'\n",
        "    {{{x}}}\n",
        "    EOF\n",
        "    echo `ls {{{x}}}` ${HOME:{{{x}}}} $(( {{{x}}} + 1 )) \\{{{x}}} ${{{x}}} arr[{{{x}}}]=1\n",
    ))
    .load();
}

#[test]
fn backtick_expressions_follow_the_same_rules() {
    // Refusals are reported where the interpolation is, in the expression.
    let problem = only_error("v := \"x\"\nexport w := `cat <<'EOF'\n{{v}}\nEOF`\n");
    assert_eq!(
        problem.message,
        "`{{v}}` is inside a here-document with a quoted delimiter, where the shell expands nothing"
    );
    assert_eq!(problem.primary(), "v");
    let problem = only_error("v := \"x\"\nexport w := `echo \\{{v}}`\n");
    assert_eq!(problem.message, "`{{v}}` is directly after a backslash, which would keep the shell from expanding it");
    let problem = only_error("r(x):\n    echo {{`echo \"$(( {{x}} ))\"`}}\n");
    assert_eq!(problem.message, ARITHMETIC);
    // In each place a value can go, it goes as text, in a variable of the
    // command's own.
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(concat!(
        "v := \"$(touch MARK) 'q' \\\"d\\\"\"\n",
        "items := [\"a b\", \"c\"]\n",
        "word := `printf '%s' {{v}}`\n",
        "double := `printf '%s' \"<{{v}}>\"`\n",
        "single := `printf '%s' '<{{v}}>'`\n",
        "document := `cat <<EOF\n{{v}} ${unset:-{{v}}}\nEOF`\n",
        "words := `printf '<%s>' {{items}} \"{{items}}\" {{v + \"!\"}}`\n",
        "names := `env | grep '^__jig_' | sort | tr '\\n' ' '`\n",
        "seen := `printf '%s' {{v}} >/dev/null; env | grep '^__jig_' | cut -d= -f1 | sort | tr '\\n' ' '`\n",
        "r:\n    printf '%s\\n' {{word}} {{double}} {{single}} {{document}} {{words}} {{names}} {{seen}}\n",
    ));
    let outcome = fixture.run("r");
    outcome.assert_success();
    assert_eq!(
        outcome.stdout(),
        "$(touch MARK) 'q' \"d\"\n<$(touch MARK) 'q' \"d\">\n<$(touch MARK) 'q' \"d\">\n\
         $(touch MARK) 'q' \"d\" $(touch MARK) 'q' \"d\"\n<a b><c><a b c><$(touch MARK) 'q' \"d\"!>\n\n__jig_v \n"
    );
    assert_no_marker(&fixture.root, "backticks");
}

// ---- other interpreters ----------------------------------------------------

#[test]
fn fish_scripts_do_not_take_interpolations() {
    let problem = only_error("set shell := [\"fish\", \"-c\"]\nr(x):\n    echo {{x}}\n");
    assert_eq!(
        problem.message,
        "`{{x}}` cannot be used in a script for `fish`: jig only knows how POSIX shells refer to a value"
    );
    assert_eq!(problem.primary(), "{{x}}");
    assert!(problem.help().contains("environment variable"), "{}", problem.help());
    assert!(problem.help().contains("{{{...}}}"), "{}", problem.help());
    // In every place, forwarding included, and in backticks.
    let problems = project(concat!(
        "set shell := [\"fish\", \"-c\"]\n",
        "export v := `echo {{w}}`\n",
        "w := \"x\"\n",
        "r(x, --flag):\n    echo \"{{x}}\" '{{x}}' {{--flag}}\n",
    ))
    .load_err();
    assert_eq!(problems.errors().len(), 4, "{}", problems.rendered());
    assert!(problems.errors().iter().all(|message| message.contains("cannot be used in a script for `fish`")));
    // The environment and raw interpolations are how values get there.
    project("set shell := [\"fish\", \"-c\"]\nr(x, --n: int = 1):\n    echo $x {{{n}}}\n").load();
    // Other names that are not POSIX shells.
    for shell in ["nu", "pwsh", "python3", "node", "busybox"] {
        let problem = only_error(&format!("set shell := [\"{shell}\", \"-c\"]\nr(x):\n    echo {{{{x}}}}\n"));
        assert!(problem.message.contains(&format!("cannot be used in a script for `{shell}`")), "{}", problem.message);
    }
}

#[test]
fn a_python_script_does_not_take_interpolations() {
    let problem = only_error("greet(name):\n    #!/usr/bin/env python3\n    print(\"hello\", {{name}})\n");
    assert_eq!(
        problem.message,
        "`{{name}}` cannot be used in a script for `python3`: jig only knows how POSIX shells refer to a value"
    );
    assert!(problem.help().contains("os.environ[\"name\"]"), "{}", problem.help());
    // The interpreter is found through `env`, its options and assignments.
    for line in
        ["#!/usr/bin/python3", "#!/usr/bin/env -S python3 -u", "#!/usr/bin/env -i LANG=C fish", "#!/usr/bin/env node"]
    {
        let problems = project(&format!("r(x):\n    {line}\n    print({{{{x}}}})\n")).load_err();
        assert!(problems.errors()[0].contains("cannot be used in a script for"), "{line}: {:?}", problems.errors());
    }
    // A `#!` line that is itself interpolated names nobody.
    let problem = only_error("r(interp, x):\n    #!{{{interp}}}\n    print({{x}})\n");
    assert_eq!(
        problem.message,
        "`{{x}}` cannot be used in a script for this script's interpreter: jig only knows how POSIX shells refer \
         to a value"
    );
    // A POSIX shell on the `#!` line is fine whatever the module's shell is.
    project("set shell := [\"fish\", \"-c\"]\nr(x):\n    #!/usr/bin/env -S bash -eu\n    echo {{x}} \"{{x}}\"\n")
        .load();
}

#[test]
fn a_python_script_reads_the_environment_or_takes_raw_text() {
    if !Path::new("/usr/bin/env").exists() || std::process::Command::new("python3").arg("--version").output().is_err() {
        eprintln!("python3 not available; skipping");
        return;
    }
    let fixture = project(concat!(
        "greet(name, --times: int = 2):\n",
        "    #!/usr/bin/env python3\n",
        "    import os\n",
        "    print(os.environ[\"name\"] * {{{times}}})\n",
    ));
    let outcome = fixture.run_invocation(invocation("greet").arg("name", "$(touch MARK)\"'"));
    outcome.assert_success();
    assert_eq!(outcome.stdout(), "$(touch MARK)\"'$(touch MARK)\"'\n");
    assert_eq!(outcome.values(), [vec![]], "no variables for a script that has no references");
    assert_no_marker(&fixture.root, "python");
}

#[test]
fn a_body_is_a_file_only_if_it_is_written_with_a_shebang() {
    if common::skip_without_sh() {
        return;
    }
    // A value cannot turn a shell script into a `#!` script (and so pick
    // its own interpreter): the first line as written decides.
    let fixture = project("r(first):\n    {{{first}}}\n    echo \"ran as $0\"\n");
    let outcome = fixture.run_invocation(invocation("r").arg("first", "#!/bin/cat"));
    outcome.assert_success();
    assert_eq!(outcome.stdout(), "ran as sh\n");
}

// ---- an interpolation at every position of tricky scripts -------------------

/// Put `{{v}}` at every position (or every `step`th) of every snippet; where
/// jig accepts the script, run it with each breakout value. Whatever the
/// script does, no value may be executed.
fn interpolation_at_every_position(shell: &str, setting: &str, snippets: &[&str]) {
    // `JIG_TEST_QUICK=1` tries every third position instead of every one.
    let step = if std::env::var_os("JIG_TEST_QUICK").is_some() { 3 } else { 1 };
    let mut scripts: Vec<(&str, String)> = Vec::new();
    for (number, snippet) in snippets.iter().enumerate() {
        for at in positions(snippet).into_iter().skip(number % step).step_by(step) {
            let (before, after) = snippet.split_at(at);
            scripts.push((before, format!("{before}{{{{v}}}}{after}")));
        }
    }
    let (accepted, refused, runs) = std::thread::scope(|scope| {
        let workers: Vec<_> = scripts
            .chunks(scripts.len().div_ceil(4).max(1))
            .map(|chunk| {
                scope.spawn(move || {
                    let (mut accepted, mut refused, mut runs) = (0, 0, 0);
                    for (before, script) in chunk {
                        let source = format!("set shell := {setting}\nt(v):\n{}", indent(script));
                        let fixture = project(&source);
                        let Ok(project) = fixture.try_load() else {
                            refused += 1;
                            continue;
                        };
                        accepted += 1;
                        for value in BREAKOUTS {
                            // (See `commands_that_evaluate_their_arguments`.)
                            if takes_variable_names(before) && value.contains("[$(") {
                                continue;
                            }
                            let outcome = run_with(&project, invocation("t").arg("v", value), &fixture.options(), true);
                            runs += 1;
                            let rendered = outcome.scripts().first().cloned().unwrap_or_default();
                            assert_no_marker(
                                &fixture.root,
                                &format!("{shell}\ntemplate:\n{script}\nvalue: {value:?}\nrendered:\n{rendered}"),
                            );
                        }
                    }
                    (accepted, refused, runs)
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .fold((0, 0, 0), |a, b| (a.0 + b.0, a.1 + b.1, a.2 + b.2))
    });
    eprintln!("{shell}: {accepted} templates accepted, {refused} refused, {runs} runs");
    assert!(accepted > refused, "most positions take an interpolation");
}

fn at_every_position_in(shell: &str) {
    let Some((shell, setting)) = shells().into_iter().find(|(name, _)| *name == shell) else {
        eprintln!("{shell} not available; skipping");
        return;
    };
    interpolation_at_every_position(shell, setting, &SNIPPETS);
    if matches!(shell, "bash" | "zsh") {
        interpolation_at_every_position(shell, setting, &BASH_SNIPPETS);
    }
}

#[test]
fn an_interpolation_anywhere_in_a_script_is_never_executed_sh() {
    at_every_position_in("sh");
}

#[test]
fn an_interpolation_anywhere_in_a_script_is_never_executed_bash() {
    at_every_position_in("bash");
}

#[test]
fn an_interpolation_anywhere_in_a_script_is_never_executed_zsh() {
    at_every_position_in("zsh");
}

#[test]
fn an_interpolation_anywhere_in_a_script_is_never_executed_dash() {
    at_every_position_in("dash");
}

#[test]
fn an_interpolation_anywhere_in_a_script_is_never_executed_ash() {
    at_every_position_in("ash");
}

// ---- a deeper search, on demand ---------------------------------------------

/// Random scripts made of the pieces of shell syntax, valid or not, with an
/// interpolation in them. Not part of the regular run: it starts tens of
/// thousands of shells. `cargo test -p jig-engine --test quoting -- --ignored`
/// runs it; `JIG_TEST_SOUP=<n>` sets the number of scripts per shell and
/// `JIG_TEST_SEED=<n>` picks other scripts.
#[test]
#[ignore = "slow: a random search for scripts where a value gets executed"]
fn random_scripts_never_execute_a_value() {
    let count: usize = std::env::var("JIG_TEST_SOUP").ok().and_then(|n| n.parse().ok()).unwrap_or(3000);
    let shells = shells();
    let seed = std::env::var("JIG_TEST_SEED").ok().and_then(|n| n.parse().ok()).unwrap_or(0xdeadbeefcafef00d);
    let scripts = soup(count, seed);
    std::thread::scope(|scope| {
        for (shell, setting) in &shells {
            let scripts = &scripts;
            scope.spawn(move || {
                let (mut accepted, mut runs) = (0, 0);
                for script in scripts {
                    let source = format!("set shell := {setting}\nt(v):\n{}", indent(script));
                    let fixture = project(&source);
                    let Ok(project) = fixture.try_load() else { continue };
                    accepted += 1;
                    for value in BREAKOUTS {
                        let outcome = run_with(&project, invocation("t").arg("v", value), &fixture.options(), true);
                        runs += 1;
                        let rendered = outcome.scripts().first().cloned().unwrap_or_default();
                        assert_no_marker(
                            &fixture.root,
                            &format!("{shell}\ntemplate:\n{script}\nvalue: {value:?}\nrendered:\n{rendered}"),
                        );
                    }
                }
                eprintln!("{shell}: {accepted} of {} random scripts accepted, {runs} runs", scripts.len());
            });
        }
    });
}
