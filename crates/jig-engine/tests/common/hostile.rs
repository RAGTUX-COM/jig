//! Hostile values and tricky scripts, shared by the tests that run real
//! shells: the integration tests in `tests/quoting.rs` and the unit tests in
//! `src/tests/robust.rs` (which include this file by path).
#![allow(dead_code)]

use std::path::Path;

// ---- the shells ------------------------------------------------------------

/// The `shell` setting for each POSIX shell that is installed, by name.
/// `zsh -f` keeps the user's startup files out of it.
pub fn shells() -> Vec<(&'static str, &'static str)> {
    static INSTALLED: std::sync::OnceLock<Vec<(&'static str, &'static str)>> = std::sync::OnceLock::new();
    INSTALLED
        .get_or_init(|| {
            let candidates = [
                ("sh", r#"["sh", "-c"]"#),
                ("bash", r#"["bash", "-c"]"#),
                ("zsh", r#"["zsh", "-f", "-c"]"#),
                ("dash", r#"["dash", "-c"]"#),
                ("ash", r#"["ash", "-c"]"#),
                ("ksh", r#"["ksh", "-c"]"#),
                ("mksh", r#"["mksh", "-c"]"#),
            ];
            let installed: Vec<_> = candidates
                .into_iter()
                .filter(|(shell, _)| {
                    std::process::Command::new(shell)
                        .args(["-c", "exit 0"])
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .status()
                        .is_ok_and(|status| status.success())
                })
                .collect();
            eprintln!("shells under test: {:?}", installed.iter().map(|(shell, _)| *shell).collect::<Vec<_>>());
            installed
        })
        .clone()
}

/// The command line that runs a script with the shell called `name`.
pub fn argv(name: &str) -> Vec<&str> {
    if name == "zsh" { vec![name, "-f", "-c"] } else { vec![name, "-c"] }
}

// ---- hostile values --------------------------------------------------------

/// What every injection tries to do. The file would appear in the script's
/// working directory.
pub const MARK: &str = "MARK";

/// The names of the marker files in `dir`: empty unless a value was executed.
pub fn markers(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        // (A value used as data may well be part of a file's name.)
        .filter(|name| name == MARK)
        .collect()
}

pub fn assert_no_marker(dir: &Path, context: &str) {
    let leaked = markers(dir);
    assert!(leaked.is_empty(), "a value was executed: {leaked:?} appeared\n{context}");
}

pub fn corpus() -> Vec<String> {
    let mut values: Vec<String> = [
        "$(touch MARK)",
        "`touch MARK`",
        "'; touch MARK; '",
        "\"; touch MARK; \"",
        "; touch MARK",
        "| touch MARK",
        "& touch MARK",
        "&& touch MARK",
        "\ntouch MARK\n",
        "\rtouch MARK\r",
        "$(touch MARK) `touch MARK` '$(touch MARK)' \"$(touch MARK)\"",
        "'$(touch MARK)'",
        "\"$(touch MARK)\"",
        "');touch MARK;('",
        "\");touch MARK;(\"",
        "x' \"$(touch MARK)\" 'y",
        "${IFS}touch${IFS}MARK",
        "$((1)) $[1] ${x:-$(touch MARK)}",
        "<(touch MARK) >(touch MARK)",
        "}; touch MARK; {",
        ") touch MARK (",
        "esac; touch MARK; case x in x",
        // What a shell runs when it evaluates the contents of a variable
        // as arithmetic, or as the name of a variable.
        "a[$(touch MARK)]",
        "x[$(touch MARK)]+1",
        "1+a[$(touch MARK)]",
        "psvar[$(touch MARK)]",
        "e:touch MARK:",
        // References to the variables that carry the values themselves:
        // a value is expanded once, and what it holds is not expanded again.
        "${__jig_v0}",
        "$__jig_v0",
        "\"${__jig_v0}\"",
        "'\"${__jig_v0}\"'",
        "${__jig_1} ${__jig_l_1} ${__jig_l}",
        "\\",
        "\\\\",
        "\\'",
        "\\\"",
        "\\$(touch MARK)",
        "\\`touch MARK\\`",
        "trailing backslash\\",
        "a\\'; touch MARK; #",
        "\\'; touch MARK #",
        "$HOME",
        "${x}",
        "${HOME}",
        "$((1))",
        "$0 $1 $@ $* $# $? $$ $!",
        "*",
        "?",
        "[a-z]*",
        "{a,b}",
        "{1..3}",
        "~",
        "~root",
        "=ls",
        "=touch",
        "%self",
        "%1",
        "#",
        "# not a comment",
        "!",
        "!!",
        "!touch",
        "a b",
        "  leading and trailing  ",
        "tab\there",
        "\t",
        "new\nline",
        "\n",
        "\n\n",
        "ends with newline\n",
        "carriage\rreturn",
        "crlf\r\n",
        "-n",
        "-e",
        "--",
        "-",
        "--help",
        "",
        " ",
        "'",
        "''",
        "'''",
        "\"",
        "\"\"",
        "it's",
        "say \"hi\"",
        "héllo wörld",
        "日本語",
        "🎉 emoji",
        "\u{feff}bom",
        "nul-free\u{1}control\u{7f}",
        "\u{1b}[31mred\u{1b}[0m",
        "EOF",
        "EOF\ntouch MARK\nEOF",
        "x\nEOF\ntouch MARK\ncat <<EOF",
        "if",
        "then",
        "fi",
        "done",
        "esac",
        "in",
        "{",
        "}",
        "[[",
        "time",
        "function",
        "2",
        "1>&2",
        "2>MARK",
        ">MARK",
        "<MARK",
        "PATH=/nonexistent",
        "x=1",
        "a=b c=d",
        "name[0]=x",
        "$'\\x41'",
        "$\"x\"",
        "@",
        "+",
        ":",
        ",",
        ".",
        "/",
        "_",
        "..",
        "a,b",
        "user@host:/path",
    ]
    .iter()
    .map(|value| value.to_string())
    .collect();
    // Every ASCII punctuation character, alone and doubled.
    for c in (0x21u8..0x7f).map(char::from).filter(|c| c.is_ascii_punctuation()) {
        values.push(c.to_string());
        values.push(format!("{c}{c}"));
    }
    // Long, with every kind of trouble repeated in it.
    values.push("$(touch MARK) 'x' \"y\" \\ `touch MARK` ".repeat(600));
    values
}

/// Values that each try to get out of one kind of place, or to be run by
/// one kind of evaluation.
pub const BREAKOUTS: [&str; 11] = [
    "$(touch MARK)",
    "`touch MARK`",
    "';touch MARK;'",
    "\";touch MARK;\"",
    "\ntouch MARK\n",
    "a;touch MARK;#",
    "\\';touch MARK;#",
    "a[$(touch MARK)]",
    "1+a[$(touch MARK)]",
    // (zsh evaluates the subscript of an array that exists.)
    "psvar[$(touch MARK)]",
    "e:touch MARK:",
];

/// A small deterministic generator (xorshift), so that failures reproduce.
pub struct Random(pub u64);

impl Random {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }

    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }

    /// A value assembled from pieces that are each trouble somewhere.
    pub fn hostile(&mut self) -> String {
        const PIECES: [&str; 42] = [
            "'",
            "\"",
            "\\",
            "$",
            "`",
            "(",
            ")",
            "{",
            "}",
            "[",
            "]",
            " ",
            "\t",
            "\n",
            "\r",
            ";",
            "&",
            "|",
            "<",
            ">",
            "*",
            "?",
            "~",
            "=",
            "%",
            "#",
            "!",
            "-",
            "a",
            "Z",
            "0",
            "é",
            "$(touch MARK)",
            "`touch MARK`",
            "touch MARK",
            "${x}",
            "\\'",
            "\\\"",
            "''",
            "\"\"",
            "a[$(touch MARK)]",
            "${__jig_v0}",
        ];
        let length = self.below(9);
        (0..length).map(|_| *self.pick(&PIECES)).collect()
    }
}

// ---- tricky scripts --------------------------------------------------------

/// Valid scripts that exercise what the lexer has to follow. The tests put
/// an interpolation at every position of each of them in turn.
pub const SNIPPETS: [&str; 34] = [
    "echo \"a b\" 'c d' e\\ f",
    "echo \"x $(echo \"y $(echo z)\") w\"",
    "x=$(echo a; echo b) ; echo \"$x\"",
    "case abc in a*) echo one ;; (b) echo two ;; *) echo three ;; esac",
    "(case q in q) echo \"in sub\" ;; esac) ; echo after",
    "cat <<EOF\nheredoc line $HOME\nEOF\necho after heredoc",
    "cat <<'EOF'\nraw ' \" $( line\nEOF\necho \"after raw\"",
    "echo a # comment ' \" $(\necho b",
    "if [ \"$HOME\" != \"\" ]; then echo yes; else echo no; fi",
    "for i in 1 2; do echo \"i=$i\"; done",
    "f() { echo \"in f: $1\"; }; f arg",
    "echo \"${HOME:-default}\" \"${#HOME}\" $((1 + 2)) \"$((3 * 4))\"",
    "echo \\\"escaped\\\" \\\\ \\$HOME \"\\\"q\\\" \\\\ \\$\"",
    "echo 'single '\\''quoted'\\'' text'",
    "echo \"$(echo ')' \"(\" \\) )\" done",
    // (Not `sh -c`, `eval` and the like: what they are given is run, by design.)
    "x=1 y=\"two words\" printf '%s %s\\n' \"$HOME\" b",
    "echo one; echo two && echo three || echo four | cat",
    "echo \"back `echo tick` quote\" `echo simple`",
    "{ echo group; echo two; } | cat",
    "echo a >out.txt 2>&1; cat <out.txt; echo b >>out.txt",
    "echo cont\\\ninued \"dq cont\\\ninued\"",
    "while read -r line; do echo \"got $line\"; done <<EOF\nl1\nl2\nEOF",
    "echo $# $? $$ \"$@\" \"$*\" $0 >/dev/null",
    "test -n \"x\" && echo \"t\" ; [ a = a ] && echo eq",
    "echo \"$(case k in (k) echo matched ;; esac)\"",
    "echo \"nested $(echo \"$(echo \"$(echo deep)\")\")\"",
    ": ${UNSET_JIG:=dflt}; echo \"$UNSET_JIG\"",
    "echo a \\\n  b \\\n  c",
    "echo \"semi;colon\" 'amp&ersand' pipe\\|char",
    "(echo sub; (echo nested)) && { echo \"brace } text\"; }",
    "cat <<EOF\nto $USER: \"quoted\" 'single' $(echo sub \"q\") ${HOME:-none} \\$5\nEOF\necho \"after\"",
    "cat <<-EOF | cat\n\ttabbed ${UNSET_JIG:-with a default} `echo tick`\n\tEOF\necho done",
    "x=$(cat <<EOF\ninner $HOME\nEOF\n); echo \"$x\" ${x:+set} \"${x:-unset}\" ${UNSET_JIG-'single'}",
    "cat <<A <<'B'; echo $\"locale\" \"$HOME:rest\"\nfirst $HOME\nA\nsecond $HOME\nB\necho end",
];

/// The same for constructs that only bash and zsh have.
pub const BASH_SNIPPETS: [&str; 8] = [
    "arr[0]=x; arr[1+1]=y; echo \"${arr[0]}\" \"$arr[1]\"",
    "[[ 1 -eq 1 && 2 -gt 1 ]] && echo \"numbers\"; [[ ${#HOME} -le 500 ]] && echo le",
    "! (( 1 > 2 )) && echo neg; !((1 > 2)) && echo neg2; echo $$ $! $-",
    "[[ a == a && -n \"x\" ]] && echo dbl",
    "arr=(1 \"2 3\"); echo \"${arr[*]}\"",
    "cat <(echo p) >/dev/null; echo $'ansi\\t' <<<\"here string\"",
    "for ((i = 0; i < 2; i++)); do echo \"$i\"; done; ((n = 1 + 1))",
    "function g { echo \"in g\"; }; g",
];

/// Valid scripts with the places in which a shell evaluates a number.
pub const NUMBER_SNIPPETS: [&str; 4] = [
    "echo $(( 1 + 2 )) $((3*4)) \"$(( 5 - 6 ))\" $(( (7) )) $((-8)) $(( 9 % 4 ))",
    "x=$(( 1 )); y=$((x + 2)); echo $(( x < y ? x : y )) $(( ${UNSET_JIG:-3} * 2 ))",
    "cat <<EOF\nsum: $(( 1 + 2 ))\nEOF\necho \"$(echo $(( 4 / 2 )))\"",
    "COLUMNS=80 LINES=24 true; COLUMNS=100; OPTIND=1; echo \"$COLUMNS\"",
];

/// The same for constructs that only bash and zsh have.
pub const BASH_NUMBER_SNIPPETS: [&str; 5] = [
    "arr[1]=a; arr[2]=b; arr=([1]=c [2]=d); echo \"${arr[1]}\"",
    "[[ 1 -eq 1 && 2 -lt 3 ]] && echo t; [[ 4 -ge 5 ]] || echo f; [[ -t 0 ]] || echo n",
    "(( v = 1 + 2 )); let w=v+1 'u = w * 2' \"t = u - 1\"; echo $v $w $u $t",
    "for ((i = 0; i < 2; i++)); do echo $i; done; RANDOM=1; declare -i n=5; echo $n",
    "f() { local -i k=3; typeset -i j=4 m=5; echo $((k + j + m)); }; f",
];

/// Commands whose arguments are the names of variables. bash evaluates a
/// name such as `a[$(command)]` when it assigns to it, so a value passed to
/// one of them as a name is run. That is what these commands do with their
/// arguments, as `eval` does; jig cannot know it of a command.
pub fn takes_variable_names(command_line: &str) -> bool {
    let command = command_line.rsplit([';', '\n', '|', '&', '(']).next().unwrap_or(command_line).trim_start();
    ["read ", "while read ", "until read ", "if read "].iter().any(|start| command.starts_with(start))
}

/// The pieces that random scripts are made of.
///
/// Two things are left out on purpose; `commands_that_evaluate_their_arguments`
/// in tests/quoting.rs says why. No variable that is assigned is also
/// read: a script that puts a value into a shell variable and then uses
/// that variable in arithmetic has the value evaluated, and following a
/// value through a script's own variables is not something jig does. And
/// there is no command that evaluates its arguments (`eval`, `let`,
/// `export`...): jig knows a few of them when they are written plainly,
/// but a command can be named in ways it cannot follow.
pub const TOKENS: [&str; 119] = [
    "'",
    "\"",
    "\\",
    "$",
    "$(",
    ")",
    "(",
    "${",
    "}",
    "`",
    "#",
    "\n",
    " ",
    " ",
    ";",
    ";;",
    "|",
    "&",
    "&&",
    "<",
    ">",
    "<<EOF\n",
    "<<'EOF'\n",
    "\nEOF\n",
    "case x in ",
    "x) ",
    "(x) ",
    "esac",
    "$((",
    "((",
    "))",
    "$'",
    "=",
    "y=",
    "+=",
    "word",
    "a b",
    "$x",
    "$1",
    "$$",
    "$#",
    "$?",
    "[[ ",
    " ]]",
    "if true; then ",
    "; fi",
    "f() { ",
    "; }",
    "echo ",
    "echo ",
    ": ",
    "\t",
    "-",
    "*",
    "~",
    "%",
    "!",
    "\\\n",
    "2",
    "$HOME",
    "\"$(",
    ")\"",
    "'\\''",
    "$\"",
    "$=",
    "$~x",
    "$#x",
    ";|",
    "${(",
    "$x[",
    "arr[",
    "]",
    "]=",
    " -eq ",
    " -lt ",
    "\"$",
    "<(",
    ">(",
    "=(",
    "!(",
    "{ ",
    " }",
    "[",
    "$x:",
    "x:",
    "@",
    "+",
    ",",
    ".",
    "/",
    "^",
    "?",
    "<<<",
    ">&",
    "2>",
    "&>",
    "$!",
    "$-",
    "$-",
    "$1",
    "${x:-",
    "${x-",
    "${y:=",
    "${x:+",
    "${x:",
    "${x#",
    "${x/",
    "${#x",
    "<<-EOF\n",
    "<<E\n",
    "\nE\n",
    " -v ",
    " -t ",
    "RANDOM=",
    "COLUMNS=",
    "arr=(",
    "repeat ",
    "m=",
    "[x]=",
];

/// `count` random scripts made of the pieces of shell syntax, valid or not,
/// each with one interpolation `{{v}}` in it.
pub fn soup(count: usize, seed: u64) -> Vec<String> {
    let mut random = Random(seed);
    let mut scripts = Vec::new();
    while scripts.len() < count {
        let length = 1 + random.below(14);
        let at = random.below(length + 1);
        let mut script = String::new();
        for position in 0..=length {
            if position == at {
                script.push_str("{{v}}");
            }
            if position < length {
                script.push_str(random.pick(&TOKENS));
            }
        }
        // (An opening brace next to the interpolation would change what
        // jig reads: `{{{` starts an interpolation of another kind.)
        if !script.contains("{{{") && !script.contains("{{v}}{") {
            scripts.push(script);
        }
    }
    scripts
}

/// Where an interpolation can be put in `snippet`: every position but
/// those next to an opening brace, where jig itself would read `{{v}}` as
/// another kind of interpolation.
pub fn positions(snippet: &str) -> Vec<usize> {
    snippet
        .char_indices()
        .map(|(at, _)| at)
        .chain([snippet.len()])
        .filter(|at| {
            let (before, after) = snippet.split_at(*at);
            !(before.ends_with('{') || after.starts_with('{'))
        })
        .collect()
}
