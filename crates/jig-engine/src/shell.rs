//! Which program interprets a script, and what that means for interpolation.
//!
//! jig knows how a POSIX shell refers to a variable in each place of a
//! script. For any other interpreter (fish, nushell, PowerShell, Python, ...)
//! it does not, and `{{expr}}` is refused there rather than written wrongly.

use crate::shlex::{Context, Unsafe};
use jig_model::ast::{Body, Fragment};

/// The kind of program that reads a script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Family {
    /// sh, bash, dash, ash, ksh, mksh or zsh.
    Posix { zsh: bool },
    /// Anything else, by name (`None` when the name is not known).
    Other(Option<String>),
}

const POSIX_SHELLS: [&str; 7] = ["sh", "bash", "dash", "ash", "ksh", "mksh", "zsh"];

/// The family of a program by its name or path: `/bin/bash`, `zsh-5.9`, `ksh93`.
fn program_family(program: &str) -> Family {
    let name = program.rsplit('/').next().unwrap_or(program);
    // A version suffix: digits and dots, optionally after a hyphen.
    let base = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    let base = base.strip_suffix('-').unwrap_or(base);
    if POSIX_SHELLS.contains(&base) {
        Family::Posix { zsh: base == "zsh" }
    } else {
        Family::Other(Some(name.to_string()).filter(|n| !n.is_empty()))
    }
}

/// The family of a command line: its first word, looking through `env`
/// (with its options and `NAME=value` words) to the program it runs.
pub(crate) fn command_family<'a>(words: impl IntoIterator<Item = &'a str>) -> Family {
    // Elements of a `shell` setting may hold several words (`env -S "bash -eu"`).
    let mut words = words.into_iter().flat_map(str::split_whitespace);
    let Some(first) = words.next() else { return Family::Other(None) };
    if first.rsplit('/').next() != Some("env") {
        return program_family(first);
    }
    while let Some(word) = words.next() {
        match word {
            "-u" | "-C" | "--unset" | "--chdir" => {
                words.next();
            }
            "-S" | "--split-string" | "--" | "-" => {}
            _ if word.starts_with("--split-string=") => return program_family(&word["--split-string=".len()..]),
            _ if word.starts_with("-S") => return program_family(&word[2..]),
            _ if word.starts_with('-') => {}
            _ if word.contains('=') => {}
            _ => return program_family(word),
        }
    }
    Family::Other(None)
}

/// Whether a body is run from a file through its `#!` line. This is decided
/// from the text as written: a body that only starts with `#!` once values
/// are inserted is passed to the module's shell like any other.
pub(crate) fn is_shebang(body: &Body) -> bool {
    matches!(body.fragments.first(), Some(Fragment::Text(text)) if text.node.starts_with("#!"))
}

/// The family of the program that will interpret a recipe's body: the
/// interpreter on its `#!` line, or else the module's shell.
pub(crate) fn body_family(body: &Body, shell: &[String]) -> Family {
    if !is_shebang(body) {
        return command_family(shell.iter().map(String::as_str));
    }
    let Some(Fragment::Text(text)) = body.fragments.first() else { return Family::Other(None) };
    match text.node.split_once('\n') {
        Some((line, _)) => command_family([&line[2..]]),
        // The line runs on into an interpolation (or the body is one line).
        None if body.fragments.len() == 1 => command_family([&text.node[2..]]),
        None => Family::Other(None),
    }
}

/// A problem with where an interpolation is, as a message and a help text.
/// `what` is the interpolation as written, e.g. `{{target}}`.
///
/// `integer` says that an interpolation which is an integer by its type
/// would be accepted in this very place, and this one is not known to be.
pub(crate) fn unsafe_place(what: &str, problem: Unsafe, integer: bool) -> (String, String) {
    const VARIABLE: &str = "assign the value to a shell variable first (`value={{...}}`) and use that";
    const INTEGER: &str = "give the parameter the type `int`, which jig checks, and use its environment \
                           variable there";
    const FILE: &str = "to send the output to a file named by a value, write `>{{...}} 2>&1`";
    if integer {
        // The same place, and something that can be done about it here.
        let (message, _) = unsafe_place(what, problem, false);
        let help = "an interpolation that is an integer by its type is accepted here: give the parameter the \
                    type `int` (an `int` parameter, an integer literal, `len(...)`, and sums and variables made \
                    of those are integers)";
        let help = match problem {
            Unsafe::DescriptorTarget => format!("{help}; {FILE}"),
            _ => help.to_string(),
        };
        return (message, help);
    }
    let (place, help) = match problem {
        Unsafe::QuotedHeredoc => (
            "inside a here-document with a quoted delimiter, where the shell expands nothing",
            "leave the delimiter unquoted (`<<EOF`), and write `\\$` for any `$` in the document that is \
             meant literally"
                .to_string(),
        ),
        Unsafe::Backquotes => (
            "inside a `...` command substitution, which jig does not follow",
            "write the command substitution as `$(...)`".to_string(),
        ),
        Unsafe::ParameterExpansion => (
            "inside `${...}`, where the shell may evaluate it as an expression",
            format!(
                "an interpolation can be the word of a default, as in `${{name:-{{{{...}}}}}}`; for an offset or \
                 a length, {INTEGER}; for a pattern, {VARIABLE}"
            ),
        ),
        Unsafe::UnquotedAssignment => (
            "in the word of a `${name:=...}` that is not inside double quotes, where the shell splits what was \
             assigned into words",
            "put the expansion in double quotes, as in `: \"${name:={{...}}}\"`".to_string(),
        ),
        Unsafe::Arithmetic => (
            "inside an arithmetic expression, where the shell would evaluate the value as an expression \
             (which can run commands)",
            format!("{INTEGER}, as in `$((count + 1))`"),
        ),
        Unsafe::AnsiQuotes => (
            "inside `$'...'`, where the shell expands nothing",
            "end the `$'...'` before the interpolation and start it again after, or use ordinary quotes".to_string(),
        ),
        Unsafe::AfterBackslash => (
            "directly after a backslash, which would keep the shell from expanding it",
            "remove the backslash: a value is passed exactly as it is, and nothing in it needs escaping".to_string(),
        ),
        Unsafe::AfterDollar => (
            "directly after `$`, which would be read together with it",
            "if a literal `$` is meant, write `\\$`".to_string(),
        ),
        Unsafe::AfterParameter => (
            "directly after a special parameter (`$$`, `$#`, `$?`, ...), and shells do not agree on where \
             such a parameter ends",
            "write the parameter with braces, as in `${$}` or `${#}`".to_string(),
        ),
        Unsafe::Subscript => (
            "inside the `[...]` of an array element, which shells evaluate as an arithmetic expression \
             (which can run commands)",
            format!("{INTEGER}, as in `name[$index]`"),
        ),
        Unsafe::ArithmeticTest => (
            "an operand of `-eq`, `-lt`, `-t` or the like in `[[ ... ]]`, which shells evaluate as an \
             arithmetic expression (which can run commands)",
            format!("{INTEGER}; to compare numbers, `[ ... ]` evaluates nothing"),
        ),
        Unsafe::NameTest => (
            "what `-v` tests in `[[ ... ]]`: the name of a variable, and shells evaluate a subscript in such a \
             name (which can run commands)",
            "write the name itself in the script".to_string(),
        ),
        Unsafe::RepeatCount => (
            "the count of a `repeat` loop, which zsh evaluates as an arithmetic expression (which can run \
             commands)",
            format!("{INTEGER}, as in `repeat $count`"),
        ),
        Unsafe::IntegerVariable => (
            "assigned to a variable that shells keep as a number: they evaluate what is assigned as an \
             arithmetic expression (which can run commands)",
            format!("{INTEGER}, as in `COLUMNS=$width`"),
        ),
        Unsafe::VariableName => (
            "the name of a variable for `export`, `declare`, `unset` or the like, and shells evaluate a \
             subscript in such a name (which can run commands)",
            "write the name itself in the script".to_string(),
        ),
        Unsafe::DescriptorTarget => (
            "in the target of `>&` or `<&`, which is the number of a file descriptor: given anything else \
             there, bash before version 5.3 expands it a second time (which can run commands)",
            format!(
                "{FILE}; for the number of a file descriptor, give the parameter the type `int` and write the \
                 interpolation as the whole target, unquoted (`>&{{{{...}}}}`)"
            ),
        ),
        Unsafe::PatternParentheses => (
            "inside the parentheses of a glob pattern, which shells read by rules of their own (zsh runs \
             commands named there)",
            format!("{VARIABLE} in the pattern"),
        ),
        Unsafe::Unclear(after) => {
            return (
                format!("`{what}` comes after {after}, where jig cannot tell how the shell reads the script"),
                format!("simplify the script before this point, or {VARIABLE}"),
            );
        }
    };
    (format!("`{what}` is {place}"), help)
}

/// The problem with `{{--name}}` in a place that is not a word of a command.
pub(crate) fn forward_place(what: &str, context: Context) -> (String, String) {
    let place = match context {
        Context::DoubleQuoted => "inside double quotes or a here-document",
        Context::SingleQuoted => "inside single quotes",
        Context::Comment => "inside a comment",
        Context::Word(flags) if flags.assignment => "in the value of an assignment",
        Context::Word(_) => "here",
    };
    (
        format!("`{what}` forwards an option as separate words, which it cannot do {place}"),
        "put it where an argument of a command goes, outside any quotes".to_string(),
    )
}

/// The problem with a quoted interpolation in a script for another interpreter.
pub(crate) fn other_interpreter(what: &str, program: &Option<String>) -> (String, String) {
    let interpreter = match program {
        Some(name) => format!("`{name}`"),
        None => "this script's interpreter".to_string(),
    };
    (
        format!(
            "`{what}` cannot be used in a script for {interpreter}: jig only knows how POSIX shells refer to a value"
        ),
        "read the value from its environment variable (`$name` in most shells, `os.environ[\"name\"]` in Python), \
         or insert it exactly as it is with `{{{...}}}`"
            .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn family(line: &str) -> Family {
        command_family([line])
    }

    const POSIX: Family = Family::Posix { zsh: false };

    fn other(name: &str) -> Family {
        Family::Other(Some(name.to_string()))
    }

    #[test]
    fn posix_shells_by_name() {
        for shell in ["sh", "bash", "dash", "ash", "ksh", "mksh", "/bin/sh", "/usr/local/bin/bash"] {
            assert_eq!(family(shell), POSIX, "{shell}");
        }
        assert_eq!(family("zsh"), Family::Posix { zsh: true });
        assert_eq!(family("/usr/bin/zsh -f"), Family::Posix { zsh: true });
        // Versioned names.
        assert_eq!(family("bash5"), POSIX);
        assert_eq!(family("ksh93"), POSIX);
        assert_eq!(family("/opt/bin/bash-5.2"), POSIX);
        assert_eq!(family("zsh-5.9"), Family::Posix { zsh: true });
        assert_eq!(command_family(["bash", "-euo", "pipefail", "-c"]), POSIX);
    }

    #[test]
    fn everything_else_is_other() {
        for program in ["fish", "nu", "pwsh", "python3", "node", "ruby", "perl", "csh", "tcsh", "rc", "busybox", "sudo"]
        {
            assert_eq!(family(program), other(program), "{program}");
        }
        assert_eq!(family("/usr/bin/python3.12 -u"), other("python3.12"));
        // Names that merely contain a shell's name.
        assert_eq!(family("bashful"), other("bashful"));
        assert_eq!(family("fish-sh"), other("fish-sh"));
        assert_eq!(family("shx"), other("shx"));
        assert_eq!(family(""), Family::Other(None));
        assert_eq!(command_family([]), Family::Other(None));
    }

    #[test]
    fn env_is_looked_through() {
        assert_eq!(family("/usr/bin/env bash"), POSIX);
        assert_eq!(family("env zsh"), Family::Posix { zsh: true });
        assert_eq!(family("/usr/bin/env python3"), other("python3"));
        assert_eq!(family("/usr/bin/env -S bash -eu"), POSIX);
        assert_eq!(family("/usr/bin/env -Sbash -eu"), POSIX);
        assert_eq!(family("/usr/bin/env --split-string=fish -N"), other("fish"));
        assert_eq!(family("/usr/bin/env -i FOO=bar -u BAZ sh"), POSIX);
        assert_eq!(family("/usr/bin/env -S -i PATH=/bin fish"), other("fish"));
        assert_eq!(family("/usr/bin/env -C /tmp -- dash"), POSIX);
        assert_eq!(family("/usr/bin/env"), Family::Other(None));
        assert_eq!(family("/usr/bin/env -i"), Family::Other(None));
        assert_eq!(command_family(["/usr/bin/env", "bash", "-c"]), POSIX);
        assert_eq!(command_family(["env", "-S", "fish -c"]), other("fish"));
    }
}
