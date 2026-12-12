//! The claim that makes passing values by reference robust, tested on
//! its own: a reference written in the *wrong* form for its place may
//! expand to the wrong text, or not expand at all, but it does not run
//! anything.
//!
//! jig decides where an interpolation stands by reading the script's static
//! text, and a shell may read that text differently. When values were
//! inserted into the script, any such disagreement let a crafted value out
//! of its quotes. With references, the worst a disagreement does is pick
//! the wrong one of three forms. So these tests ignore what the lexer says
//! about the place and write every form in every place it accepts, in
//! scripts made at random and at every position of scripts that are hard
//! to read, and run them in real shells with values that create a marker
//! file if any part of them is ever executed.
//!
//! What is left out, and why:
//!
//! - Places that jig refuses because the shell *evaluates* what a variable
//!   holds there (arithmetic, subscripts, `${name:offset}`, glob
//!   qualifiers and the rest: see `shlex`) or expands it a second time
//!   (the target of `>&`, in bash before 5.3), and everything after a
//!   point where the lexer gave up. Those are load errors; no reference
//!   is ever written there.
//! - One combination, which the tests count rather than hide: an unquoted
//!   reference (`${name}`, the form for double quotes) where the shell
//!   reads the *start of a command*. The shell splits the value into words
//!   there and runs them as a command line, as it would for `$name`. No
//!   shell syntax in the value is interpreted, but its first word is run.
//!   The right form in that place is `"${name}"`, which is one word.

use super::hostile::{self, BASH_NUMBER_SNIPPETS, BASH_SNIPPETS, BREAKOUTS, MARK, NUMBER_SNIPPETS, SNIPPETS};
use crate::shlex::{self, Number, Piece, Unsafe};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// The forms a reference is written in, by the place each is for.
const FORMS: [(&str, &str); 3] =
    [("word", "\"${__jig_v}\""), ("double quotes", "${__jig_v}"), ("single quotes", "'\"${__jig_v}\"'")];

/// The form that is an unquoted reference.
const UNQUOTED: usize = 1;

/// A script with one interpolation, written `{{v}}`, and the forms to try.
struct Template {
    script: String,
    forms: Vec<usize>,
}

/// Which forms to try in `script`: all of them where jig accepts the
/// interpolation or refuses it only because a reference would not expand
/// there; none (`None`) where jig refuses it because it would be
/// evaluated, or cannot follow the script.
fn template(script: &str) -> Option<Template> {
    let (before, after) = script.split_once("{{v}}")?;
    let forms = match shlex::classify(&[Piece::Text(before), Piece::Hole, Piece::Text(after)]).first()? {
        Ok(_) => vec![0, 1, 2],
        Err(
            Unsafe::QuotedHeredoc
            | Unsafe::AnsiQuotes
            | Unsafe::AfterBackslash
            | Unsafe::AfterDollar
            | Unsafe::AfterParameter,
        ) => vec![0, 1, 2],
        Err(_) => return None,
    };
    Some(Template { script: script.to_string(), forms })
}

/// Run `script` with `shell`, the variable holding `value`.
fn run(shell: &str, script: &str, value: &str, dir: &Path) {
    let (program, arguments) = hostile::argv(shell).split_first().map(|(p, a)| (*p, a.to_vec())).unwrap();
    let child = Command::new(program)
        .args(arguments)
        .arg(script)
        .env("__jig_v", value)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if let Ok(mut child) = child {
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(None) if started.elapsed() < Duration::from_secs(20) => {
                    std::thread::sleep(Duration::from_micros(300));
                }
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                _ => break,
            }
        }
    }
}

/// The marker files in `dir`, which are removed: the names that start
/// with `MARK`, without that start.
fn markers(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(rest) = name.strip_prefix(MARK) {
            let _ = std::fs::remove_file(entry.path());
            found.push(rest.to_string());
        }
    }
    found
}

/// Whether running `script` with `value` in the variable leaves a marker.
fn marked(shell: &str, script: &str, value: &str, dir: &Path) -> bool {
    run(shell, script, value, dir);
    !markers(dir).is_empty()
}

/// A value was executed where nothing accounts for it.
struct Finding {
    shell: &'static str,
    script: String,
    form: &'static str,
    value: &'static str,
}

#[derive(Default)]
struct Tally {
    templates: usize,
    runs: usize,
    /// Templates in which the interpolation is where the shell reads a command.
    commands: usize,
    /// Runs in which an unquoted reference there ran the value's words.
    split_into_a_command: usize,
}

impl Tally {
    fn add(&mut self, other: &Tally) {
        self.templates += other.templates;
        self.runs += other.runs;
        self.commands += other.commands;
        self.split_into_a_command += other.split_into_a_command;
    }
}

/// What the marker of the probe for a command position is called.
const PROBE: &str = "probe";

/// Try every form in one template with every hostile value. Each run has
/// a marker file of its own, named after the form and the value, because
/// a script may leave a process behind that makes its marker only after
/// the shell is gone.
fn try_template(shell: &'static str, template: &Template, dir: &Path, tally: &mut Tally) -> Vec<Finding> {
    tally.templates += 1;
    let mut seen = Vec::new();
    // Is the interpolation where the shell reads a command? An unquoted
    // reference there is split into words, and the words are run.
    let unquoted = template.script.replace("{{v}}", FORMS[UNQUOTED].1);
    run(shell, &unquoted, &format!("\ntouch {MARK}{PROBE}\n"), dir);
    seen.extend(markers(dir));
    let (before, _) = template.script.split_once("{{v}}").unwrap_or_default();
    for &form in &template.forms {
        let script = template.script.replace("{{v}}", FORMS[form].1);
        for (index, value) in BREAKOUTS.iter().enumerate() {
            // (See `commands_that_evaluate_their_arguments` in tests/quoting.rs.)
            if hostile::takes_variable_names(before) && value.contains("[$(") {
                continue;
            }
            tally.runs += 1;
            run(shell, &script, &value.replace(MARK, &format!("{MARK}-{form}-{index}")), dir);
            seen.extend(markers(dir));
        }
    }
    // Whatever was left running has made its marker by now.
    std::thread::sleep(Duration::from_millis(10));
    seen.extend(markers(dir));
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let _ = std::fs::remove_file(entry.path());
    }

    // (Text of the script that follows the interpolation may have become
    // part of a marker's name.)
    let command = seen.iter().any(|name| name.starts_with(PROBE));
    tally.commands += usize::from(command);
    let mut findings = Vec::new();
    for name in seen.iter().filter(|name| !name.starts_with(PROBE)) {
        let mut parts = name.split('-').skip(1).map(|part| {
            let digits = part.len() - part.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            part[..digits].parse::<usize>().unwrap_or(usize::MAX)
        });
        let (form, index) = (parts.next().unwrap_or(usize::MAX), parts.next().unwrap_or(usize::MAX));
        let (Some((form_name, _)), Some(value)) = (FORMS.get(form), BREAKOUTS.get(index)) else {
            panic!("{shell}: a marker called {name:?} in:\n{}", template.script);
        };
        let words_are_a_command = value.split_whitespace().next() == Some("touch");
        if command && form == UNQUOTED && words_are_a_command {
            tally.split_into_a_command += 1;
        } else {
            findings.push(Finding { shell, script: template.script.clone(), form: form_name, value });
        }
    }
    findings
}

/// Try every form in every template with every hostile value, in `shell`.
fn try_forms(shell: &'static str, templates: &[Template], findings: &Mutex<Vec<Finding>>) -> Tally {
    let next = AtomicUsize::new(0);
    let tally = Mutex::new(Tally::default());
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 12);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                let dir = tempfile::tempdir().unwrap();
                let mut own = Tally::default();
                while let Some(template) = templates.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let found = try_template(shell, template, dir.path(), &mut own);
                    findings.lock().unwrap().extend(found);
                }
                tally.lock().unwrap().add(&own);
            });
        }
    });
    tally.into_inner().unwrap()
}

/// `{{v}}` at every `step`th position of every snippet.
fn at_positions(snippets: &[&str], step: usize) -> Vec<String> {
    let mut scripts = Vec::new();
    for (number, snippet) in snippets.iter().enumerate() {
        for at in hostile::positions(snippet).into_iter().skip(number % step).step_by(step) {
            let (before, after) = snippet.split_at(at);
            scripts.push(format!("{before}{{{{v}}}}{after}"));
        }
    }
    scripts
}

fn check(random: usize, seed: u64, step: usize) {
    let shells = hostile::shells();
    if shells.is_empty() {
        eprintln!("no POSIX shell available; skipping");
        return;
    }
    let mut scripts = hostile::soup(random, seed);
    scripts.extend(at_positions(&SNIPPETS, step));
    let common: Vec<Template> = scripts.iter().filter_map(|script| template(script)).collect();
    let bash_only: Vec<Template> =
        at_positions(&BASH_SNIPPETS, step).iter().filter_map(|script| template(script)).collect();
    eprintln!(
        "{} scripts, of which jig would take a reference in {} (and in {} more for bash and zsh)",
        scripts.len(),
        common.len(),
        bash_only.len()
    );
    let findings = Mutex::new(Vec::new());
    for (shell, _) in shells {
        let mut tally = try_forms(shell, &common, &findings);
        if matches!(shell, "bash" | "zsh") {
            tally.add(&try_forms(shell, &bash_only, &findings));
        }
        eprintln!(
            "{shell}: {} scripts, {} runs; in {} scripts the interpolation starts a command, and there an \
             unquoted reference ran the words of a value {} times",
            tally.templates, tally.runs, tally.commands, tally.split_into_a_command
        );
    }
    let findings = findings.into_inner().unwrap();
    let report: Vec<String> = findings
        .iter()
        .take(40)
        .map(|f| format!("{}: the form for {} with {:?} in:\n{}\n", f.shell, f.form, f.value, f.script))
        .collect();
    assert!(findings.is_empty(), "{} values were executed:\n{}", findings.len(), report.join("\n"));
}

/// Every form in every place: nothing is executed.
#[test]
fn a_reference_in_the_wrong_form_runs_nothing() {
    check(250, 0x5eed_f00d_cafe_0001, 7);
}

/// The same with many more scripts: `cargo test -p jig-engine --lib robust
/// -- --ignored`. `JIG_TEST_SOUP=<n>` sets the number of random scripts
/// and `JIG_TEST_SEED=<n>` picks other ones.
#[test]
#[ignore = "slow: every form of a reference in thousands of random scripts"]
fn a_reference_in_the_wrong_form_runs_nothing_at_length() {
    let count = std::env::var("JIG_TEST_SOUP").ok().and_then(|n| n.parse().ok()).unwrap_or(4000);
    let seed = std::env::var("JIG_TEST_SEED").ok().and_then(|n| n.parse().ok()).unwrap_or(0xdead_beef_cafe_f00d);
    check(count, seed, 1);
}

/// What redirections do with their targets, operator by operator. A shell
/// expands the target once, with one exception: bash before 5.3 takes
/// `>&word` (and `1>&word`), where the word is not a number, for `&>word`
/// and expands the word again, which runs a command substitution that the
/// value holds. So nothing but an integer is taken in the target of a
/// duplication, however it is written there, and every form is tried in
/// the target of everything else.
#[test]
fn a_redirection_expands_its_target_once() {
    const DUPLICATIONS: [&str; 16] = [
        "echo hi >&{{v}}",
        "echo hi 1>&{{v}}",
        "echo hi 2>&{{v}}",
        "echo hi >& {{v}}",
        "echo hi >&x{{v}}",
        "echo hi >&\"{{v}}\"",
        "echo hi >&'{{v}}'",
        "echo hi >&${UNSET_JIG:-{{v}}}",
        "echo hi >&$(printf %s {{v}})",
        "echo hi >&\"$(printf %s \"{{v}}\")\"",
        "echo hi >&{{v}} 2>&1",
        "echo hi >&{{v}}-",
        "{ echo hi; } >&{{v}}",
        "exec >&{{v}}",
        "cat <&{{v}}",
        "cat 0<&{{v}}-",
    ];
    const OTHERS: [&str; 13] = [
        "echo hi >{{v}}",
        "echo hi > {{v}}",
        "echo hi >>{{v}}",
        "echo hi >|{{v}}",
        "echo hi 2>{{v}}",
        "echo hi >{{v}} 2>&1",
        "echo hi 2>&1 >{{v}}",
        "echo hi >&2 >{{v}}",
        "echo hi >x{{v}}",
        "cat <{{v}}",
        "cat <>{{v}}",
        "cat >&2 <<EOF\n{{v}}\nEOF",
        "cat >&2<<EOF\n{{v}}\nEOF",
    ];
    const BASH_OTHERS: [&str; 7] = [
        "echo hi &>{{v}}",
        "echo hi &>>{{v}}",
        "echo hi {fd}>{{v}}",
        "cat <<<{{v}}",
        "echo hi |& cat >{{v}}",
        "echo hi >&<(printf %s {{v}})",
        "echo hi >& >(cat {{v}})",
    ];
    for script in DUPLICATIONS {
        let (before, after) = script.split_once("{{v}}").unwrap();
        let place = shlex::classify(&[Piece::Text(before), Piece::Hole, Piece::Text(after)]);
        assert_eq!(place, [Err(Unsafe::DescriptorTarget)], "{script}");
    }
    let mut report = Vec::new();
    for (shell, _) in hostile::shells() {
        let dir = tempfile::tempdir().unwrap();
        let mut tally = Tally::default();
        let bash_only: &[&str] = if matches!(shell, "bash" | "zsh") { &BASH_OTHERS } else { &[] };
        for script in OTHERS.iter().chain(bash_only) {
            let template = template(script).unwrap_or_else(|| panic!("no value may go in: {script}"));
            assert_eq!(template.forms.len(), FORMS.len(), "{script}");
            for f in try_template(shell, &template, dir.path(), &mut tally) {
                report.push(format!("{}: the form for {} with {:?} in:\n{}\n", f.shell, f.form, f.value, f.script));
            }
        }
        eprintln!("{shell}: {} scripts, {} runs", tally.templates, tally.runs);
    }
    assert!(report.is_empty(), "{} values were executed:\n{}", report.len(), report.join("\n"));
}

/// The combination that the tests above count: an unquoted reference at
/// the start of a command is split into words, which are run, in every
/// shell but zsh (which does not split). The form jig writes there is one
/// word: the name of a command and nothing else.
#[test]
fn an_unquoted_reference_at_the_start_of_a_command() {
    for (shell, _) in hostile::shells() {
        let dir = tempfile::tempdir().unwrap();
        let marked = |script: &str, value: &str| marked(shell, script, value, dir.path());
        assert_eq!(marked("${__jig_v}", "\ntouch MARK\n"), shell != "zsh", "{shell}");
        assert_eq!(marked("${__jig_v}", "touch MARK"), shell != "zsh", "{shell}");
        // As one word, the value names a command, here one that does not exist.
        assert!(!marked("\"${__jig_v}\"", "\ntouch MARK\n"), "{shell}");
        assert!(!marked("\"${__jig_v}\"", "touch MARK"), "{shell}");
        // That is what `{{command}} MARK` in a recipe asks for.
        assert!(marked("\"${__jig_v}\" MARK", "touch"), "{shell}");
        // Whatever the form, shell syntax in a value is not syntax.
        for (_, form) in FORMS {
            for value in ["x; touch MARK", "$(touch MARK)", "`touch MARK`", "x && touch MARK", "x | touch MARK"] {
                assert!(!marked(form, value), "{shell}: {form} with {value:?}");
                assert!(!marked(&format!("echo {form}"), value), "{shell}: echo {form} with {value:?}");
            }
        }
    }
}

// ---- integers where the shell evaluates a number -----------------------------

/// The integers that are tried in every place that takes one.
const EXTREMES: [&str; 8] = ["0", "1", "-1", "7", "-3", "1000000", "9223372036854775807", "-9223372036854775808"];

/// What shells say when they cannot read a script or an expression.
const COMPLAINTS: [&str; 10] = [
    "syntax error",
    "bad math expression",
    "parse error",
    "unexpected",
    "bad substitution",
    "operand expected",
    "expecting",
    "lvalue required",
    "illegal number",
    "invalid arithmetic",
];

/// `script` with the reference to an integer written into its one hole,
/// if the hole is a place where jig would write one.
fn with_integer(script: &str) -> Option<String> {
    let (before, after) = script.split_once("{{v}}")?;
    let hole = *shlex::examine(&[Piece::Text(before), Piece::Hole, Piece::Text(after)]).first()?;
    let written = match hole.number? {
        Number::Name => "__jig_v",
        Number::Reference => "${__jig_v}",
        Number::Word => "\"${__jig_v}\"",
    };
    assert!(hole.place.is_err(), "a number where any value may go: {script}");
    Some(format!("{before}{written}{after}"))
}

/// Run `script` with the variable holding `value` and return what the
/// shell said about the reference, if it could not read it: a complaint
/// about syntax that names the variable or shows its value.
fn complaint(shell: &str, script: &str, value: &str, dir: &Path) -> Option<String> {
    let (program, arguments) = hostile::argv(shell).split_first().map(|(p, a)| (*p, a.to_vec())).unwrap();
    let log = dir.join("stderr");
    let child = Command::new(program)
        .args(arguments)
        .arg(script)
        .env("__jig_v", value)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&log).unwrap())
        .spawn();
    if let Ok(mut child) = child {
        let started = Instant::now();
        while matches!(child.try_wait(), Ok(None)) {
            // (A loop that counts up to a number such as these never ends.)
            if started.elapsed() > Duration::from_secs(2) {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            std::thread::sleep(Duration::from_micros(300));
        }
    }
    let said = std::fs::read_to_string(&log).unwrap_or_default();
    let digits = value.trim_start_matches('-');
    said.lines()
        .find(|line| {
            let lower = line.to_lowercase();
            COMPLAINTS.iter().any(|complaint| lower.contains(complaint))
                && (line.contains("__jig_v") || (digits.len() >= 7 && line.contains(digits)))
        })
        .map(str::to_string)
}

/// `{{v}}` in place of each number that is written in the snippets.
fn in_place_of_numbers(snippets: &[&str]) -> Vec<String> {
    let mut scripts = Vec::new();
    for snippet in snippets {
        let bytes = snippet.as_bytes();
        let mut at = 0;
        while at < bytes.len() {
            let start = at;
            while at < bytes.len() && bytes[at].is_ascii_digit() {
                at += 1;
            }
            if at > start {
                scripts.push(format!("{}{{{{v}}}}{}", &snippet[..start], &snippet[at..]));
            } else {
                at += 1;
            }
        }
    }
    scripts
}

/// A limit of dash before 0.5.13 and not a reading of the reference: it
/// keeps `OPTIND` as a C `int` and refuses to assign it a number that
/// does not fit in one, or a negative one (`Illegal number`), where later
/// versions and the other shells take any integer. Nothing else is
/// excused: not another shell, variable or complaint.
fn optind_is_out_of_range_for_dash(shell: &str, script: &str, value: &str, said: &str) -> bool {
    matches!(shell, "sh" | "dash")
        && script.contains("OPTIND=\"${__jig_v}\"")
        && value.parse::<i64>().is_ok_and(|number| !(0..=i64::from(i32::MAX)).contains(&number))
        && said.ends_with(&format!(": Illegal number: {value}"))
}

/// In every place where jig writes a reference to an integer, in random
/// scripts and at every position of scripts that compute, the shells read
/// the reference as a number whatever the number is: a value is right for
/// a place if `1` is. (And a number is all that can be there: see
/// `nothing_but_an_integer_is_passed_where_the_shell_evaluates_a_number`.)
#[test]
fn an_integer_reference_is_read_as_a_number_whatever_the_number() {
    let shells = hostile::shells();
    if shells.is_empty() {
        eprintln!("no POSIX shell available; skipping");
        return;
    }
    let mut common = hostile::soup(1500, 0x1e70_f1e7_0f1e_7001);
    common.extend(at_positions(&SNIPPETS, 1));
    common.extend(at_positions(&NUMBER_SNIPPETS, 1));
    common.extend(in_place_of_numbers(&NUMBER_SNIPPETS));
    let mut bash_only = at_positions(&BASH_SNIPPETS, 1);
    bash_only.extend(at_positions(&BASH_NUMBER_SNIPPETS, 1));
    bash_only.extend(in_place_of_numbers(&BASH_SNIPPETS));
    bash_only.extend(in_place_of_numbers(&BASH_NUMBER_SNIPPETS));
    let common: Vec<String> = common.iter().filter_map(|script| with_integer(script)).collect();
    let bash_only: Vec<String> = bash_only.iter().filter_map(|script| with_integer(script)).collect();
    eprintln!("{} scripts take an integer (and {} more for bash and zsh)", common.len(), bash_only.len());
    assert!(common.len() > 80 && bash_only.len() > 60, "the places are there to be tried");

    let findings = Mutex::new(Vec::new());
    for (shell, _) in shells {
        let mut scripts: Vec<&String> = common.iter().collect();
        if matches!(shell, "bash" | "zsh") {
            scripts.extend(&bash_only);
        }
        let next = AtomicUsize::new(0);
        let runs = AtomicUsize::new(0);
        let workers = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 12);
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    let dir = tempfile::tempdir().unwrap();
                    while let Some(script) = scripts.get(next.fetch_add(1, Ordering::Relaxed)) {
                        // A script that is wrong whatever the number says nothing.
                        if complaint(shell, script, "1", dir.path()).is_some() {
                            continue;
                        }
                        for value in EXTREMES {
                            // (zsh reads no more than 18 digits of a number.)
                            if shell == "zsh" && value.len() > 19 {
                                continue;
                            }
                            runs.fetch_add(1, Ordering::Relaxed);
                            if let Some(said) = complaint(shell, script, value, dir.path())
                                && !optind_is_out_of_range_for_dash(shell, script, value, &said)
                            {
                                findings.lock().unwrap().push(format!("{shell}, {value}: {said}\n{script}\n"));
                            }
                        }
                        assert!(markers(dir.path()).is_empty(), "{shell}: something was run by\n{script}");
                    }
                });
            }
        });
        eprintln!("{shell}: {} scripts, {} runs", scripts.len(), runs.load(Ordering::Relaxed));
    }
    let findings = findings.into_inner().unwrap();
    assert!(findings.is_empty(), "{} complaints:\n{}", findings.len(), findings[..findings.len().min(30)].join("\n"));
}
