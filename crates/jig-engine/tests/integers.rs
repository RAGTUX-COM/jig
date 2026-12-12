//! `{{expr}}` where the shell evaluates a number: arithmetic, subscripts,
//! the numeric tests of `[[ ... ]]`, assignments to numeric variables; and
//! where it takes the number of a file descriptor, the target of `>&`.
//!
//! What a variable holds is evaluated there, so nothing may be passed that
//! could be more than a number. An interpolation is accepted in such a
//! place only when the jigfile itself says that it is an integer; these
//! tests cover what counts as one, what is written for it, and that real
//! shells then compute with it what they should.

mod common;

use common::hostile::{assert_no_marker, shells};
use common::{invocation, project, run_with};
use jig_model::{StepStatus, Value};

/// The help of a refusal in a place that would take an integer.
const TAKES_AN_INTEGER: &str = "an interpolation that is an integer by its type is accepted here: give the parameter \
                                the type `int` (an `int` parameter, an integer literal, `len(...)`, and sums and \
                                variables made of those are integers)";

// ---- each place, in each shell -----------------------------------------------

/// A place that takes an integer: a script for the parameter `n` that
/// prints something, and what it prints (`None` for a value that the
/// script is not meant for).
struct Place {
    name: &'static str,
    body: &'static str,
    expected: fn(i64) -> Option<String>,
    /// The shells that have the construct; all of them when empty.
    only: &'static [&'static str],
}

const VALUES: [i64; 9] = [0, 1, 7, -1, -3, 1_000_000, -1_000_000, i64::MAX, i64::MIN];

fn some(value: impl ToString) -> Option<String> {
    Some(value.to_string())
}

/// A subscript that every shell with arrays takes.
fn small(n: i64) -> bool {
    (1..=7).contains(&n)
}

const BASH_AND_ZSH: &[&str] = &["bash", "zsh"];
const WITH_DOUBLE_BRACKETS: &[&str] = &["bash", "zsh", "ash"];

fn places() -> Vec<Place> {
    let place = |name, body, expected, only| Place { name, body, expected, only };
    vec![
        // Arithmetic expansion: the name of the variable is the operand.
        place("arithmetic", "printf '%s' $(( {{n}} ))", some, &[]),
        place("arithmetic, no spaces", "printf '%s' $(({{n}}))", some, &[]),
        place("sum", "printf '%s' $(( {{n}} + 1 ))", |n| some(n.wrapping_add(1)), &[]),
        place("difference", "printf '%s' $((5-{{n}}))", |n| some(5_i64.wrapping_sub(n)), &[]),
        place("negation", "printf '%s' $((-{{n}}))", |n| some(n.wrapping_neg()), &[]),
        place("product", "printf '%s' $(( 2 * {{n}} ))", |n| some(n.wrapping_mul(2)), &[]),
        place("in parentheses", "printf '%s' $(( ({{n}}) - 1 ))", |n| some(n.wrapping_sub(1)), &[]),
        place("twice", "printf '%s' $(( {{n}} - {{n}} ))", |_| some(0), &[]),
        place("comparison", "printf '%s' $(( {{n}} < 5 ))", |n| some(i64::from(n < 5)), &[]),
        place(
            "inside double quotes",
            "printf '%s' \"n=$(( {{n}} - 1 ))\"",
            |n| Some(format!("n={}", n.wrapping_sub(1))),
            &[],
        ),
        place("in an assignment", "x=$(( {{n}} + 2 )); printf '%s' \"$x\"", |n| some(n.wrapping_add(2)), &[]),
        place(
            "in the word of a default",
            "printf '%s' $(( ${JIG_TEST_UNSET:-{{n}}} + 1 ))",
            |n| some(n.wrapping_add(1)),
            &[],
        ),
        place(
            "in a here-document",
            "cat <<EOF\n$(( {{n}} + 1 ))\nEOF",
            |n| Some(format!("{}\n", n.wrapping_add(1))),
            &[],
        ),
        place(
            "in a command substitution",
            "printf '%s' \"$(printf '%s' $(( {{n}} + 1 )))\"",
            |n| some(n.wrapping_add(1)),
            &[],
        ),
        place(
            "in a backtick expression",
            "printf '%s' {{`printf '%s' $(( {{n}} + 1 ))`}}",
            |n| some(n.wrapping_add(1)),
            &[],
        ),
        // The arithmetic command, the arithmetic `for` and `let`.
        place(
            "arithmetic command",
            "(( v = {{n}} + 1 )); printf '%s' \"$v\"",
            |n| some(n.wrapping_add(1)),
            BASH_AND_ZSH,
        ),
        place(
            "arithmetic for",
            "for ((i = {{n}}; i < {{n}} + 2; i++)); do printf '%s,' \"$i\"; done",
            |n| (n < i64::MAX - 2).then(|| format!("{n},{},", n + 1)),
            BASH_AND_ZSH,
        ),
        place("let", "let v={{n}}+1; printf '%s' \"$v\"", |n| some(n.wrapping_add(1)), BASH_AND_ZSH),
        place("let, quoted", "let \"v = {{n}} * 2\"; printf '%s' \"$v\"", |n| some(n.wrapping_mul(2)), BASH_AND_ZSH),
        place(
            "let, single-quoted",
            "let 'v = {{n}} - 1'; printf '%s' \"$v\"",
            |n| some(n.wrapping_sub(1)),
            BASH_AND_ZSH,
        ),
        // Subscripts: `${name}` is the whole subscript.
        place(
            "subscript",
            "arr[{{n}}]=x; for e in \"${arr[@]}\"; do printf '%s' \"$e\"; done",
            |n| small(n).then(|| "x".to_string()),
            BASH_AND_ZSH,
        ),
        place(
            "key of an array assignment",
            "arr=([{{n}}]=v); for e in \"${arr[@]}\"; do printf '%s' \"$e\"; done",
            |n| small(n).then(|| "v".to_string()),
            BASH_AND_ZSH,
        ),
        place(
            "key of an associative array",
            "declare -A m; m[{{n}}]=v; for k in \"${!m[@]}\"; do printf '%s' \"$k\"; done",
            some,
            &["bash"],
        ),
        place(
            "subscript of an expansion",
            "arr=(a b c d e f g h); printf '%s' $arr[{{n}}] \"$arr[{{n}}]\"",
            |n| small(n).then(|| ["aa", "bb", "cc", "dd", "ee", "ff", "gg"][n as usize - 1].to_string()),
            &["zsh"],
        ),
        // Tests: a word of its own.
        place(
            "left of a test",
            "if [[ {{n}} -eq 7 ]]; then printf yes; else printf no; fi",
            |n| some(if n == 7 { "yes" } else { "no" }),
            WITH_DOUBLE_BRACKETS,
        ),
        place(
            "right of a test",
            "if [[ 5 -lt {{n}} ]]; then printf yes; else printf no; fi",
            |n| some(if 5 < n { "yes" } else { "no" }),
            WITH_DOUBLE_BRACKETS,
        ),
        place(
            "both sides of a test",
            "if [[ {{n}} -le {{n}} && {{n}} -ne 2 ]]; then printf yes; else printf no; fi",
            |_| some("yes"),
            WITH_DOUBLE_BRACKETS,
        ),
        place(
            "grouped tests",
            "if [[ ( {{n}} -eq 7 ) || ! (5 -ge {{n}}) ]]; then printf yes; else printf no; fi",
            |n| some(if n == 7 || n > 5 { "yes" } else { "no" }),
            BASH_AND_ZSH,
        ),
        place(
            "file descriptor of a test",
            "if [[ -t {{n}} ]]; then printf tty; else printf no; fi",
            |n| (0..=7).contains(&n).then(|| "no".to_string()),
            WITH_DOUBLE_BRACKETS,
        ),
        // The count of `repeat`.
        place(
            "repeat",
            "repeat {{n}}; do printf x; done",
            |n| (n <= 7).then(|| "x".repeat(n.max(0) as usize)),
            &["zsh"],
        ),
        // Variables that are kept as numbers.
        place("numeric variable", "COLUMNS={{n}}; printf '%s' \"$COLUMNS\"", some, &[]),
        place("numeric variable for a command", "LINES={{n}} sh -c 'printf %s \"$LINES\"'", some, &[]),
        place("exported numeric variable", "export COLUMNS={{n}}; printf '%s' \"$COLUMNS\"", some, &[]),
        place("seed", "RANDOM={{n}}; printf ok", |_| some("ok"), &["bash", "zsh"]),
        place("declared integer", "declare -i v={{n}}; printf '%s' \"$v\"", some, BASH_AND_ZSH),
        place("local integer", "f() { local -i v={{n}}; printf '%s' \"$v\"; }; f", some, BASH_AND_ZSH),
        place(
            "second declared integer",
            "typeset -i a=1 v={{n}}; printf '%s' \"$((a + v))\"",
            |n| some(n.wrapping_add(1)),
            BASH_AND_ZSH,
        ),
        place("zsh integer", "integer v={{n}}; printf '%s' \"$v\"", some, &["zsh"]),
        // The target of a duplication: the number of a file descriptor.
        place(
            "target of a duplication",
            "exec 7>&1; printf yes >&{{n}}",
            |n| (n == 1 || n == 7).then(|| "yes".to_string()),
            &[],
        ),
        place(
            "target of a duplication of another descriptor",
            "sh -c 'printf yes >&2' 2>&{{n}}",
            |n| (n == 1).then(|| "yes".to_string()),
            &[],
        ),
        place(
            "target of an input duplication",
            "printf yes | cat <&{{n}}",
            |n| (n == 0).then(|| "yes".to_string()),
            &[],
        ),
    ]
}

/// What the shell itself cannot do: zsh reads no more than 18 digits of
/// a number, and says so.
fn representable(shell: &str, n: i64) -> bool {
    !(shell == "zsh" && n == i64::MIN)
}

#[test]
fn integers_in_every_place_and_every_shell() {
    let shells = shells();
    if shells.is_empty() {
        eprintln!("no POSIX shell available; skipping");
        return;
    }
    let places = places();
    let mut runs = 0;
    for (shell, setting) in &shells {
        for place in places.iter().filter(|place| place.only.is_empty() || place.only.contains(shell)) {
            let source = format!("set shell := {setting}\nt(--n: int = 0):\n{}", indent(place.body));
            let fixture = project(&source);
            let project = fixture.load();
            for n in VALUES {
                let Some(expected) = (place.expected)(n) else { continue };
                if !representable(shell, n) {
                    continue;
                }
                let outcome = run_with(&project, invocation("t").arg("n", n), &fixture.options(), true);
                runs += 1;
                let script = outcome.scripts().first().cloned().unwrap_or_default();
                let context = format!("{shell}, {}, n = {n}\n{script}\nstderr: {}", place.name, outcome.stderr());
                assert_eq!(outcome.stdout(), expected, "{context}");
                // No complaint from the shell either (`let` and `((...))`
                // say "false" with their status when the result is 0).
                assert_eq!(outcome.stderr(), "", "{context}");
                assert!(matches!(outcome.status, StepStatus::Success | StepStatus::Failed { code: 1 }), "{context}");
                // A reference, never the digits. (The backtick command
                // is a script of its own, with its own variable.)
                if n.unsigned_abs() >= 1_000_000 {
                    assert!(!script.contains(&n.unsigned_abs().to_string()), "{context}");
                }
                if place.name != "in a backtick expression" {
                    assert!(script.contains("__jig_n"), "{context}");
                    assert_eq!(outcome.given(0), [format!("__jig_n={n}")], "{context}");
                }
            }
            assert_no_marker(&fixture.root, place.name);
        }
    }
    eprintln!("{runs} runs");
}

fn indent(body: &str) -> String {
    body.lines().map(|line| format!("    {line}\n")).collect()
}

#[test]
fn what_is_written_for_an_integer() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(concat!(
        "set shell := [\"bash\", \"-c\"]\n",
        "width := 80\n",
        "t(n: int, --tag: string = \"x\"):\n",
        "    : $(( {{n}} + 1 )) \"$(( 5-{{n}} ))\" $(( {{n + 1}} * {{width}} ))\n",
        "    arr[{{n}}]=a; arr=([{{n}}]=b); : \"$arr[{{n}}]\"\n",
        "    [[ {{n}} -eq 1 || 2 -lt {{n}} || -t {{n}} ]]\n",
        "    COLUMNS={{width}} LINES={{n}} true; declare -i v={{n}}; let w={{n}}*2 'x = {{n}}'\n",
        "    : >&{{n}} 2>& {{n}} <&{{n}}\n",
        "    : {{n}} \"{{n}}\" '{{n}}' {{--tag}}\n",
    ));
    if !shells().iter().any(|(shell, _)| *shell == "bash") {
        fixture.load();
        return;
    }
    let outcome = fixture.run_invocation(invocation("t").arg("n", -3_i64));
    assert_eq!(
        outcome.scripts()[0],
        concat!(
            ": $(( __jig_n + 1 )) \"$(( 5-__jig_n ))\" $(( __jig_1 * __jig_width ))\n",
            "arr[${__jig_n}]=a; arr=([${__jig_n}]=b); : \"$arr[${__jig_n}]\"\n",
            "[[ \"${__jig_n}\" -eq 1 || 2 -lt \"${__jig_n}\" || -t \"${__jig_n}\" ]]\n",
            "COLUMNS=\"${__jig_width}\" LINES=\"${__jig_n}\" true; declare -i v=\"${__jig_n}\"; ",
            "let w=__jig_n*2 'x = __jig_n'\n",
            ": >&\"${__jig_n}\" 2>& \"${__jig_n}\" <&\"${__jig_n}\"\n",
            ": \"${__jig_n}\" \"${__jig_n}\" ''\"${__jig_n}\"'' --tag \"${__jig_tag}\"",
        )
    );
    // One variable for the parameter, however it is referred to.
    assert_eq!(outcome.given(0), ["__jig_n=-3", "__jig_1=-2", "__jig_width=80", "__jig_tag=x"]);
}

// ---- what is an integer by its type -------------------------------------------

#[test]
fn expressions_that_are_integers() {
    let fixture = common::Fixture::new(&[
        (
            "jigfile",
            concat!(
                "import \"shared.jig\"\n",
                "one := 1\n",
                "two := one + 1\n",
                "three := (two) + one\n",
                "picked := if os() == \"no such system\" { three } else { len(\"four\") }\n",
                "cpus := num_cpus()\n",
                "chain := picked + two + imported\n",
                "answer := `printf '%s' $(( {{chain}} - {{two}} ))`\n",
                "r(n: int, --m: int(0..9) = 3, --items: [string] = [\"a\", \"b\"], --flag):\n",
                "    printf '%s ' $(( {{5}} )) $(( {{-3}} )) $(( {{n + m}} )) $(( {{(n)}} ))\n",
                "    printf '%s ' $(( {{if flag { n } else { 2 }}} )) $(( {{len(items)}} )) $(( {{len(\"héllo\")}} + {{m}} ))\n",
                "    printf '%s ' $(( {{two}} )) $(( {{three}} )) $(( {{picked}} )) $(( {{chain}} )) $(( {{imported}} ))\n",
                "    printf '%s ' $(( {{if flag { if n == 4 { one } else { m } } else { (2 + (m)) }}} )) {{answer}}\n",
                "    [ $(( {{cpus}} )) -ge 1 ] && [ $(( {{num_cpus()}} )) -ge 1 ] && printf ok\n",
            ),
        ),
        ("shared.jig", "base := 40\nimported := base + 2\n"),
    ]);
    let project = fixture.load();
    if common::skip_without_sh() {
        return;
    }
    let outcome = run_with(&project, invocation("r").arg("n", 4_i64), &fixture.options(), true);
    outcome.assert_success();
    assert_eq!(outcome.stdout(), "5 -3 7 4 2 2 8 2 3 4 48 42 5 46 ok");
    let outcome = run_with(&project, invocation("r").arg("n", 4_i64).arg("flag", true), &fixture.options(), true);
    assert_eq!(outcome.stdout(), "5 -3 7 4 4 2 8 2 3 4 48 42 1 46 ok");
}

/// The errors of a project that has a recipe `r` with one refused place.
fn refusal(source: &str) -> Vec<String> {
    project(source).load_err().errors().iter().map(|error| error.to_string()).collect()
}

#[test]
fn expressions_that_are_not_known_to_be_integers() {
    // Each of these is `x` in `$(( {{x}} ))`: a value that may well be a
    // number when the recipe runs, and is not one by its type.
    let declarations = [
        ("a string parameter", "r(x: string):"),
        ("a parameter without a type", "r(x):"),
        ("a float", "r(x: float):"),
        ("a float with a range", "r(x: float(0.0..1.0) = 0.5):"),
        ("an enum of digits", "r(x: \"1\" | \"2\"):"),
        ("a list of integers", "r(--x: [int] = []):"),
        ("a flag", "r(--x):"),
        ("a path", "r(x: path):"),
        ("a string of digits", "x := \"5\"\nr:"),
        ("a float literal", "x := 5.0\nr:"),
        ("a list literal", "x := [5]\nr:"),
        ("a backtick", "x := `echo 5`\nr:"),
        ("the environment", "x := env(\"JIG_TEST_N\", \"5\")\nr:"),
        ("an integer and a string", "a := 1\nx := a + \"0\"\nr:"),
        ("an integer and a float", "x := 1 + 2.0\nr:"),
        ("an if with a string branch", "x := if os() == \"linux\" { 1 } else { \"2\" }\nr:"),
        ("a function of strings", "x := trim(\"5\")\nr:"),
        ("a string with an integer in it", "a := 5\nx := \"{{a}}\"\nr:"),
        ("a path joined", "x := 5 / 1\nr:"),
        ("a variable of such a variable", "a := `echo 5`\nb := a\nx := b\nr:"),
        ("a parameter in front of an integer variable", "x := 5\nr(x):"),
    ];
    for (what, declaration) in declarations {
        let errors = refusal(&format!("{declaration}\n    echo $(( {{{{x}}}} + 1 ))\n"));
        assert_eq!(
            errors,
            ["`{{x}}` is inside an arithmetic expression, where the shell would evaluate the value as an expression \
              (which can run commands)"],
            "{what}"
        );
        let problems = project(&format!("{declaration}\n    echo $(( {{{{x}}}} + 1 ))\n")).load_err();
        assert_eq!(problems.only().help(), TAKES_AN_INTEGER, "{what}");
        // Inserted as it is, it is the author's business, as it always was.
        project(&format!("{declaration}\n    echo $(( {{{{{{x}}}}}} + 1 ))\n")).load();
    }
    // An expression in the interpolation itself.
    for expression in
        ["n + \"1\"", "\"{{n}}\"", "if n == 1 { n } else { \"x\" }", "uppercase(\"1\")", "n + 1.5", "[n]", "n == 1"]
    {
        let errors = refusal(&format!("r(n: int):\n    echo $(( {{{{{expression}}}}} ))\n"));
        assert_eq!(errors.len(), 1, "{expression}: {errors:?}");
        assert!(errors[0].contains("is inside an arithmetic expression"), "{expression}: {errors:?}");
    }
    // Variables defined by way of each other are an error of their own;
    // working out whether they are integers ends all the same.
    let errors = refusal("p := q + 1\nq := p + 1\nr:\n    echo $(( {{p}} ))\n");
    assert!(errors.iter().any(|error| error.contains("is inside an arithmetic expression")), "{errors:?}");
    assert!(errors.len() >= 2, "{errors:?}");
}

#[test]
fn every_evaluating_place_still_refuses_what_is_not_an_integer() {
    let places = [
        "echo $(( {{x}} ))",
        "(( v = {{x}} ))",
        "for ((i = {{x}}; i < 3; i++)); do :; done",
        "let v={{x}}",
        "let \"v = {{x}}\"",
        "arr[{{x}}]=1",
        "arr=([{{x}}]=v)",
        "echo \"$arr[{{x}}]\"",
        "[[ {{x}} -eq 1 ]]",
        "[[ 1 -ge {{x}} ]]",
        "[[ -t {{x}} ]]",
        "repeat {{x}} true",
        "RANDOM={{x}}",
        "COLUMNS={{x}} ls",
        "declare -i v={{x}}",
        "integer v={{x}}",
        "echo {{`echo $(( {{x}} ))`}}",
    ];
    let declarations = [
        "r(x: string):",
        "r(x: float):",
        "r(x: \"1\" | \"2\"):",
        "r(--x: [int] = []):",
        "x := `echo 5`\nr:",
        "x := env(\"JIG_TEST_N\", \"5\")\nr:",
    ];
    for place in places {
        for declaration in declarations {
            let problems = project(&format!("{declaration}\n    {place}\n")).load_err();
            assert_eq!(problems.errors().len(), 1, "{declaration} {place}: {:?}", problems.errors());
            assert_eq!(problems.only().help(), TAKES_AN_INTEGER, "{declaration} {place}");
            // `{{{x}}}` is inserted as it is, wherever it is in a body.
            if !place.contains('`') {
                project(&format!("{declaration}\n    {}\n", place.replace("{{x}}", "{{{x}}}"))).load();
            }
        }
        // An integer loads.
        project(&format!("r(x: int = 1):\n    {place}\n")).load();
        project(&format!("x := 2 + 3\nr:\n    {place}\n")).load();
    }
}

/// The target of `>&` and `<&` is the number of a file descriptor. Given
/// anything else after `>&`, bash before 5.3 expands it a second time, so
/// nothing but an integer is taken there, and only as the whole target.
#[test]
fn the_target_of_a_duplication_takes_an_integer_only() {
    const FILE: &str = "to send the output to a file named by a value, write `>{{...}} 2>&1`";
    let declarations =
        ["r(x: string):", "r(x):", "r(x: path):", "r(x: \"1\" | \"2\"):", "x := `echo 2`\nr:", "x := \"2\"\nr:"];
    for place in
        ["echo hi >&{{x}}", "echo hi 1>&{{x}}", "echo hi 2>&{{x}}", "echo hi >& {{x}}", "cat <&{{x}}", "exec 3>&{{x}}"]
    {
        for declaration in declarations {
            let problems = project(&format!("{declaration}\n    {place}\n")).load_err();
            assert_eq!(problems.errors().len(), 1, "{declaration} {place}: {:?}", problems.errors());
            assert_eq!(
                problems.errors()[0],
                "`{{x}}` is in the target of `>&` or `<&`, which is the number of a file descriptor: given anything \
                 else there, bash before version 5.3 expands it a second time (which can run commands)",
                "{declaration} {place}"
            );
            assert_eq!(problems.only().help(), format!("{TAKES_AN_INTEGER}; {FILE}"), "{declaration} {place}");
            project(&format!("{declaration}\n    {}\n", place.replace("{{x}}", "{{{x}}}"))).load();
        }
        project(&format!("r(x: int = 1):\n    {place}\n")).load();
        project(&format!("x := 1 + 1\nr:\n    {place}\n")).load();
    }
    // Not as a part of the target, in quotes, or by way of a command or
    // of another expansion, whatever the type.
    for place in [
        "echo hi >&\"{{x}}\"",
        "echo hi >&'{{x}}'",
        "echo hi >&x{{x}}",
        "echo hi >&{{x}}-",
        "echo hi >&{{x}}{{x}}",
        "echo hi >&$(echo {{x}})",
        "echo hi >&\"$(echo \"{{x}}\")\"",
        "echo hi >&${fd:-{{x}}}",
        "cat <&\"{{x}}\"",
    ] {
        for declaration in ["r(x: int = 1):", "r(x: string):"] {
            let problems = project(&format!("{declaration}\n    {place}\n")).load_err();
            assert!(!problems.errors().is_empty(), "{declaration} {place}");
            for error in problems.errors() {
                assert!(error.contains("is in the target of `>&` or `<&`"), "{declaration} {place}: {error}");
            }
            assert!(problems.rendered().contains(&format!("help: {FILE}; for the number of a file descriptor")));
        }
    }
    let problems = project("r(--fd: int = 1):\n    echo hi >&{{--fd}}\n").load_err();
    assert!(problems.errors()[0].contains("`{{--fd}}` is in the target of `>&` or `<&`"), "{:?}", problems.errors());
    // The other redirections expand their target once: any value goes there.
    project("r(x):\n    echo hi >{{x}} 2>&1; echo hi >>{{x}}; echo hi 2>{{x}}; echo hi >&2 >{{x}}; cat <{{x}}\n")
        .load();
    project("set shell := [\"bash\", \"-c\"]\nr(x):\n    echo hi &>{{x}}; echo hi &>>{{x}}; cat <<<{{x}}\n").load();
}

#[test]
fn places_that_are_not_about_numbers_refuse_integers_too() {
    for (place, expected) in [
        ("[[ -v {{x}} ]]", "what `-v` tests"),
        ("declare -n ref={{x}}", "the name of a variable"),
        ("export {{x}}", "the name of a variable"),
        ("unset {{x}}", "the name of a variable"),
        ("echo ${HOME:{{x}}}", "inside `${...}`"),
        ("echo ${HOME:0:{{x}}}", "inside `${...}`"),
        ("echo ${arr[{{x}}]}", "inside `${...}`"),
        ("ls *({{x}})", "inside the parentheses of a glob pattern"),
        (": ${NAME:={{x}}}", "in the word of a `${name:=...}`"),
        ("echo $'{{x}}'", "inside `$'...'`"),
        ("cat <<'EOF'\n    {{x}}\n    EOF", "a quoted delimiter"),
        ("echo `expr {{x}} + 1`", "inside a `...` command substitution"),
        ("echo \\{{x}}", "directly after a backslash"),
        ("echo ${{x}}", "directly after `$`"),
        ("echo $[1 + {{x}}]", "comes after `$[...]`"),
        // An evaluating place, but not as a number of its own.
        ("echo $(( 2{{x}} ))", "inside an arithmetic expression"),
        ("echo $(( {{x}}++ ))", "inside an arithmetic expression"),
        ("arr[1+{{x}}]=1", "inside the `[...]` of an array element"),
        ("[[ \"{{x}}\" -eq 1 ]]", "an operand of `-eq`"),
        ("RANDOM=\"{{x}}\"", "assigned to a variable that shells keep as a number"),
    ] {
        let problems = project(&format!("r(x: int = 1):\n    {place}\n")).load_err();
        assert_eq!(problems.errors().len(), 1, "{place}: {:?}", problems.errors());
        assert!(problems.errors()[0].contains(expected), "{place}: {:?}", problems.errors());
        assert_ne!(problems.only().help(), TAKES_AN_INTEGER, "{place}");
    }
    // `{{--name}}` forwards words, which no such place takes, whatever
    // the option's type.
    let problems = project("r(--n: int = 1):\n    echo $(( 1 {{--n}} ))\n").load_err();
    assert!(problems.errors()[0].contains("`{{--n}}` is inside an arithmetic expression"), "{:?}", problems.errors());
    assert_ne!(problems.only().help(), TAKES_AN_INTEGER);
}

/// A value is checked against its type before a script sees it, and an
/// `int` is an integer whichever way it comes in.
#[test]
fn an_int_parameter_only_ever_holds_an_integer() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = project(concat!(
        "base := 2\n",
        "r(n: int, --m: int(0..9) = 3): (double n)\n",
        "    printf '%s' $(( {{n}} + {{m}} + {{base}} ))\n",
        "double(k: int):\n",
        "    printf '%s,' $(( {{k}} * 2 ))\n",
    ));
    let project = fixture.load();
    // As text, as it comes from a command line.
    let outcome = run_with(&project, invocation("r").arg("n", "41"), &fixture.options(), true);
    assert_eq!(outcome.stdout(), "82,46");
    assert_eq!(outcome.given(1), ["__jig_n=41", "__jig_m=3", "__jig_base=2"]);
    // What is not an integer never reaches a script.
    for hostile in [Value::from("a[$(touch MARK)]"), Value::from("1+1"), Value::from("0x10"), Value::Float(1.5)] {
        let outcome = run_with(&project, invocation("r").arg("n", hostile), &fixture.options(), true);
        assert!(outcome.error().starts_with("invalid value for `n`"), "{}", outcome.error());
        assert!(outcome.steps().is_empty());
    }
    let outcome = run_with(&project, invocation("r").arg("n", 1_i64).arg("m", "12"), &fixture.options(), true);
    assert!(outcome.error().starts_with("invalid value for `--m`"), "{}", outcome.error());
    assert_no_marker(&fixture.root, "");
}

#[test]
fn the_demo_still_loads_and_runs() {
    let demo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/demo");
    let read = |name: &str| std::fs::read_to_string(demo.join(name)).unwrap();
    let (jigfile, db, containers) = (read("jigfile"), read("db.jig"), read("containers.jig"));
    let fixture = common::Fixture::new(&[("jigfile", &jigfile), ("db.jig", &db), ("containers.jig", &containers)]);
    let project = fixture.load();
    assert!(project.warnings().is_empty());
    if !shells().iter().any(|(shell, _)| *shell == "bash") {
        return;
    }
    let outcome = run_with(&project, invocation("test").arg("jobs", 4_i64), &fixture.options(), true);
    outcome.assert_success();
    assert!(
        outcome.stdout().ends_with("testing --jobs 4 \n") || outcome.stdout().contains("--jobs 4"),
        "{}",
        outcome.stdout()
    );
}
