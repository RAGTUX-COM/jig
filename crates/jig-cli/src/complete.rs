//! Shell completion.
//!
//! The scripts printed by `--completions <shell>` are small and static:
//! on every completion they call back into jig (`jig --complete <shell>
//! <index> -- <words...>`), so what is offered always reflects the jigfile
//! in the working directory, or the one named with `-f` on the line being
//! completed. [`complete`] is the pure function behind that callback.

use crate::args::{did_you_mean, negation_id, root_error, segments};
use crate::error::{CliError, CliErrorKind};
use crate::globals::{self, GLOBALS, GlobalOpt};
use crate::style::{ColorChoice, Context, Role};
use crate::text::Rich;
use jig_model::schema::{ModuleSchema, ParamSchema, RecipeSchema, Schema};
use jig_model::{PathKind, Type};
use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

/// Looks up the values of a `choices(...)` parameter: given a recipe path
/// and a parameter name, the allowed values, or why they are unavailable.
/// The binary implements this with the engine's `Project::choices`.
pub type ChoiceResolver<'a> = dyn Fn(&[String], &str) -> Result<Vec<String>, String> + 'a;

/// A shell jig can complete for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shell {
    Bash,
    Zsh,
    Fish,
}

impl Shell {
    pub const ALL: [Shell; 3] = [Shell::Bash, Shell::Zsh, Shell::Fish];

    pub const fn name(self) -> &'static str {
        match self {
            Shell::Bash => "bash",
            Shell::Zsh => "zsh",
            Shell::Fish => "fish",
        }
    }
}

impl fmt::Display for Shell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for Shell {
    type Err = ();

    fn from_str(s: &str) -> Result<Shell, ()> {
        Shell::ALL.into_iter().find(|shell| shell.name() == s).ok_or(())
    }
}

/// One thing the current word could become.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// The whole word, e.g. `deploy`, `--replicas` or `--env=staging`.
    pub value: String,
    /// Shown beside it by shells that can (zsh, fish).
    pub description: Option<String>,
}

/// What the shell should complete itself, in addition to the candidates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Fallback {
    #[default]
    None,
    /// File names.
    Files,
    /// Directory names.
    Dirs,
}

/// The answer to one completion request.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Completions {
    /// Candidates that start with what has been typed, in the order they
    /// should be offered.
    pub candidates: Vec<Candidate>,
    pub fallback: Fallback,
}

impl Completions {
    /// The candidate words, without descriptions.
    pub fn values(&self) -> Vec<&str> {
        self.candidates.iter().map(|c| c.value.as_str()).collect()
    }
}

/// A `jig --complete ...` callback from a completion script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionRequest {
    pub shell: Shell,
    /// The command line being completed, split into words, with the
    /// shell's quoting removed; `words[0]` is the program name.
    pub words: Vec<String>,
    /// Index of the word under the cursor; may be one past the end.
    pub current: usize,
    /// Leading bytes of the current word that the shell does not count as
    /// part of what is being completed: bash breaks words at `=` and `:`,
    /// and after an opening quote.
    strip: usize,
    /// The quote the current word was left open in (bash only): what is
    /// inserted lands inside it.
    quote: Quote,
}

impl CompletionRequest {
    /// Parse what follows `--complete`: `<shell> <index> -- <words...>`.
    /// `None` if it is malformed; a completion callback must stay silent.
    pub(crate) fn from_args(args: &[String]) -> Option<CompletionRequest> {
        let [shell, index, separator, words @ ..] = args else { return None };
        let shell: Shell = shell.parse().ok()?;
        let current: usize = index.parse().ok()?;
        if separator != "--" {
            return None;
        }
        let unquoted = |words: &[String]| words.iter().map(|w| unquote(w, false).0).collect();
        Some(match shell {
            // Bash and zsh hand over the words as typed, quotes and all.
            Shell::Bash => {
                let (raw, current, broken_off) = rejoin_bash_words(words, current);
                // Readline completes what follows the last word break or,
                // inside an open quote, what follows the quote.
                let word = raw.get(current).map_or("", String::as_str);
                let (_, open) = unquote(word, false);
                let (quote, start) = match open {
                    Some((quote, at)) => (quote, at.max(broken_off)),
                    None => (Quote::None, broken_off),
                };
                let strip = unquote(word.get(..start).unwrap_or(word), false).0.len();
                CompletionRequest { shell, words: unquoted(&raw), current, strip, quote }
            }
            Shell::Zsh => CompletionRequest { shell, words: unquoted(words), current, strip: 0, quote: Quote::None },
            // Fish removes the quoting from the words before the cursor
            // itself, but hands over the one under it as typed.
            Shell::Fish => {
                let mut words = words.to_vec();
                if let Some(word) = words.get_mut(current) {
                    *word = unquote(word, true).0;
                }
                CompletionRequest { shell, words, current, strip: 0, quote: Quote::None }
            }
        })
    }

    /// What to print on stdout for the script: the candidates in the form
    /// this request's shell expects. For bash they are escaped, ready to
    /// be put on the command line as they are.
    pub fn respond(&self, schema: Option<&Schema>, choices: &ChoiceResolver) -> String {
        let completions = complete(schema, &self.words, self.current, choices);
        render(&completions, self.shell, self.strip, self.quote)
    }
}

/// The quoting a piece of text sits in on a bash command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Quote {
    /// Not quoted.
    None,
    /// `'...'`
    Single,
    /// `"..."`
    Double,
    /// `$'...'`
    Ansi,
}

/// Remove one level of shell quoting from `raw`, without expanding
/// anything: `$HOME` and `$(cmd)` stay as text. Also reports the quote
/// that is still open at the end, if any, and the byte offset just after
/// where it opened. `fish` selects fish's rules over those of bash and zsh
/// (escapes inside single quotes, no `$'...'`).
fn unquote(raw: &str, fish: bool) -> (String, Option<(Quote, usize)>) {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            '\\' => {
                if let Some((_, next)) = chars.next() {
                    out.push(next);
                }
            }
            '\'' => loop {
                match chars.next() {
                    None => return (out, Some((Quote::Single, at + 1))),
                    Some((_, '\'')) => break,
                    Some((_, '\\')) if fish => match chars.peek() {
                        Some(&(_, next @ ('\'' | '\\'))) => {
                            out.push(next);
                            chars.next();
                        }
                        _ => out.push('\\'),
                    },
                    Some((_, c)) => out.push(c),
                }
            },
            '"' => loop {
                match chars.next() {
                    None => return (out, Some((Quote::Double, at + 1))),
                    Some((_, '"')) => break,
                    Some((_, '\\')) => match chars.peek() {
                        Some(&(_, next @ ('"' | '\\' | '$' | '`'))) => {
                            out.push(next);
                            chars.next();
                        }
                        _ => out.push('\\'),
                    },
                    Some((_, c)) => out.push(c),
                }
            },
            '$' if !fish && chars.peek().is_some_and(|(_, next)| *next == '\'') => {
                chars.next();
                loop {
                    match chars.next() {
                        None => return (out, Some((Quote::Ansi, at + 2))),
                        Some((_, '\'')) => break,
                        Some((_, '\\')) => match chars.next() {
                            None => return (out, Some((Quote::Ansi, at + 2))),
                            Some((_, escaped)) => out.push(match escaped {
                                'n' => '\n',
                                't' => '\t',
                                'r' => '\r',
                                'a' => '\x07',
                                'b' => '\x08',
                                'e' | 'E' => '\x1b',
                                'f' => '\x0c',
                                'v' => '\x0b',
                                other => other,
                            }),
                        },
                        Some((_, c)) => out.push(c),
                    }
                }
            }
            c => out.push(c),
        }
    }
    (out, None)
}

/// `text` written so that bash reads it back as exactly `text` when it is
/// inserted in the given quoting. Nothing in it can end the word, start a
/// command, or be expanded.
fn escape_for_bash(text: &str, quote: Quote) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match quote {
            // Backslash everything that is not plainly inert.
            Quote::None => {
                if c.is_ascii() && !(c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c)) {
                    out.push('\\');
                }
                out.push(c);
            }
            // Only a quote can end a single-quoted string: close, add an
            // escaped quote, reopen.
            Quote::Single => match c {
                '\'' => out.push_str("'\\''"),
                c => out.push(c),
            },
            Quote::Double => match c {
                '\\' | '"' | '$' | '`' => {
                    out.push('\\');
                    out.push(c);
                }
                // History expansion happens inside double quotes and cannot
                // be escaped there: step outside for it.
                '!' => out.push_str("\"'!'\""),
                c => out.push(c),
            },
            Quote::Ansi => match c {
                '\\' | '\'' => {
                    out.push('\\');
                    out.push(c);
                }
                c => out.push(c),
            },
        }
    }
    out
}

/// Bash hands over `--env=prod` as `--env`, `=`, `prod` (and likewise at
/// `:`). Glue such pieces back together. Returns the words, the index of
/// the current one, and how many of its leading bytes bash treats as
/// already complete: candidates have to be given to bash without them.
fn rejoin_bash_words(words: &[String], current: usize) -> (Vec<String>, usize, usize) {
    let mut out: Vec<String> = Vec::with_capacity(words.len());
    let mut joined_current = current;
    let mut strip = 0;
    let mut glue_next = false;
    for (i, word) in words.iter().enumerate() {
        let is_break = !word.is_empty() && word.chars().all(|c| c == '=' || c == ':');
        let joins = out.len() > 1 && (is_break || glue_next);
        if joins {
            let last = out.len() - 1;
            if i == current {
                joined_current = last;
                strip = out[last].len() + if is_break { word.len() } else { 0 };
            }
            out[last].push_str(word);
        } else {
            if i == current {
                joined_current = out.len();
                strip = 0;
            }
            out.push(word.clone());
        }
        glue_next = is_break && joins;
    }
    if current >= words.len() {
        if glue_next {
            joined_current = out.len() - 1;
            strip = out[joined_current].len();
        } else {
            joined_current = out.len();
        }
    }
    (out, joined_current, strip)
}

/// Print the answer for a completion script: a directive line (`none`,
/// `files` or `dirs`) and then one candidate per line. Zsh gets
/// `value:description`, fish `value<TAB>description`, bash the value
/// escaped for an unquoted position on the command line.
///
/// A candidate with a control character in it (a line break, an escape) is
/// left out: it could not be offered safely.
pub fn render_completions(completions: &Completions, shell: Shell) -> String {
    render(completions, shell, 0, Quote::None)
}

/// `strip` and `quote` apply to bash: the leading bytes of each candidate
/// that are already on the line, and the quoting the rest is inserted in.
fn render(completions: &Completions, shell: Shell, strip: usize, quote: Quote) -> String {
    let mut out = String::from(match completions.fallback {
        Fallback::None => "none",
        Fallback::Files => "files",
        Fallback::Dirs => "dirs",
    });
    out.push('\n');
    for candidate in &completions.candidates {
        // The protocol is line based, and what is offered ends up on a
        // command line: a value with a line break or any other control
        // character cannot be offered at all.
        if candidate.value.is_empty() || candidate.value.chars().any(char::is_control) {
            continue;
        }
        let description =
            candidate.description.as_deref().map(|d| crate::text::sanitize(d.lines().next().unwrap_or("").trim()));
        let description = description.as_deref().filter(|d| !d.is_empty());
        match shell {
            // Bash inserts what it is given as it is, so it has to be
            // given shell syntax, not the value.
            Shell::Bash => match candidate.value.get(strip..).filter(|rest| !rest.is_empty()) {
                Some(rest) => out.push_str(&escape_for_bash(rest, quote)),
                None => continue,
            },
            // Zsh and fish take values and quote them on insertion.
            Shell::Zsh => {
                out.push_str(&candidate.value.replace('\\', "\\\\").replace(':', "\\:"));
                if let Some(description) = description {
                    out.push(':');
                    out.push_str(description);
                }
            }
            Shell::Fish => {
                out.push_str(&candidate.value);
                if let Some(description) = description {
                    out.push('\t');
                    out.push_str(description);
                }
            }
        }
        out.push('\n');
    }
    out
}

/// The script `--completions <shell>` prints. An unknown shell is a usage
/// error that lists the supported ones.
pub fn render_completion_script(shell: &str, ctx: &Context) -> Result<String, CliError> {
    match shell.parse::<Shell>() {
        Ok(shell) => Ok(script(shell, &ctx.program)),
        Err(()) => Err(unknown_shell(shell, None, ctx)),
    }
}

pub(crate) fn unknown_shell(shell: &str, schema: Option<&Schema>, ctx: &Context) -> CliError {
    let names: Vec<&str> = Shell::ALL.iter().map(|s| s.name()).collect();
    let suggestion = crate::suggest::closest(shell, names.iter().copied());
    let reason = format!("expected one of {}, got `{shell}`", names.join(", "));
    let kind = CliErrorKind::InvalidValue {
        recipe: None,
        param: globals::COMPLETIONS.to_string(),
        value: shell.to_string(),
        reason: reason.clone(),
        suggestion: suggestion.clone(),
    };
    let headline = Rich::plain("invalid value for `")
        .with(Role::Invalid, "--completions <SHELL>")
        .with(Role::Plain, format!("`: {reason}"));
    root_error(kind, headline, schema, ctx).tip_if(suggestion.map(|s| did_you_mean(&s))).build(ctx)
}

fn script(shell: Shell, program: &str) -> String {
    // The function name has to be an identifier whatever the program is called.
    let function: String = program.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    let template = match shell {
        Shell::Bash => BASH,
        Shell::Zsh => ZSH,
        Shell::Fish => FISH,
    };
    template.replace("{function}", &function).replace("{program}", program)
}

const BASH: &str = r#"# {program} completion for bash.
# Load it with:  source <({program} --completions bash)
#
# Every completion asks {program} itself, so recipes, modules and options
# always match the jigfile in use.
_{function}() {
    local IFS=$'\n'
    local cur="${COMP_WORDS[COMP_CWORD]}" directive= line
    local -a candidates=()
    COMPREPLY=()
    # {program} gets the words as typed and answers with one candidate per
    # line, already escaped for the place it goes: it is inserted verbatim,
    # and never evaluated here.
    {
        IFS= read -r directive
        while IFS= read -r line; do
            candidates+=("$line")
        done
    } < <(command {program} --complete bash "$COMP_CWORD" -- "${COMP_WORDS[@]}" 2>/dev/null)
    case $directive in
        files|dirs)
            # Leave file names to readline, which knows about quoting; with
            # no candidates of ours it takes over. Before bash 4 there is
            # no compopt: list them here instead.
            local option=default kind=-f
            if [[ $directive == dirs ]]; then
                option=dirnames kind=-d
            fi
            if ! compopt -o "$option" 2>/dev/null; then
                # After `--option=` bash hands over `=` as the word.
                case $cur in
                    =|:) cur= ;;
                esac
                COMPREPLY=($(compgen "$kind" -- "$cur"))
            fi
            ;;
    esac
    if ((${#candidates[@]})); then
        COMPREPLY+=("${candidates[@]}")
    fi
    return 0
}
# Keep jig's order (declaration order) where bash can; 4.4 and later.
complete -o nosort -F _{function} {program} 2>/dev/null || complete -F _{function} {program}
"#;

const ZSH: &str = r#"#compdef {program}
# {program} completion for zsh.
# Load it with:  source <({program} --completions zsh)
# or save it as _{function} in a directory on $fpath.
#
# Every completion asks {program} itself, so recipes, modules and options
# always match the jigfile in use.
_{function}() {
    local -a lines candidates
    local directive ret=1
    lines=("${(@f)$(command {program} --complete zsh $((CURRENT - 1)) -- "${words[@]}" 2>/dev/null)}")
    directive=${lines[1]}
    candidates=("${(@)lines[2,-1]}")
    candidates=(${candidates:#})
    if (( ${#candidates} )); then
        _describe -V '{program}' candidates && ret=0
    fi
    case $directive in
        files|dirs)
            # For `--option=path`, complete only the part after the `=`.
            [[ $PREFIX == --*=* ]] && compset -P '*='
            if [[ $directive == dirs ]]; then
                _files -/ && ret=0
            else
                _files && ret=0
            fi
            ;;
    esac
    return ret
}
if [[ "${funcstack[1]}" == "_{function}" ]]; then
    _{function} "$@"
else
    compdef _{function} {program}
fi
"#;

const FISH: &str = r#"# {program} completion for fish.
# Load it with:  {program} --completions fish | source
# or save it as ~/.config/fish/completions/{program}.fish
#
# Every completion asks {program} itself, so recipes, modules and options
# always match the jigfile in use.
function __{function}_complete
    # The words before the cursor, unquoted by fish; the one under it as
    # typed ({program} removes its quoting). Candidates come back as plain
    # values, one per line: fish quotes what it inserts.
    set -l tokens (commandline -opc)
    set -l current (commandline -ct)
    set -l output (command {program} --complete fish (count $tokens) -- $tokens "$current" 2>/dev/null)
    set -l directive $output[1]
    set -l candidates $output[2..-1]
    switch "$directive"
        case files dirs
            # For `--option=path`, complete only the part after the `=`.
            set -l prefix (string match -r -- '^--[^=]+=' "$current")
            set -l partial (string replace -r -- '^--[^=]+=' '' "$current")
            if test "$directive" = dirs
                for path in (__fish_complete_directories "$partial" '')
                    echo "$prefix$path"
                end
            else
                for path in (__fish_complete_path "$partial")
                    echo "$prefix$path"
                end
            end
    end
    if test (count $candidates) -gt 0
        printf '%s\n' $candidates
    end
end
complete -c {program} -f -a '(__{function}_complete)'
"#;

// ---------------------------------------------------------------------------
// The completion logic
// ---------------------------------------------------------------------------

/// Collects candidates that start with the word being completed.
struct Collector<'a> {
    current: &'a str,
    out: Completions,
}

impl Collector<'_> {
    fn add(&mut self, value: impl Into<String>, description: Option<&str>) {
        let value = value.into();
        if value.starts_with(self.current) && !self.out.candidates.iter().any(|c| c.value == value) {
            self.out.candidates.push(Candidate { value, description: description.map(str::to_string) });
        }
    }

    fn fallback(&mut self, fallback: Fallback) {
        self.out.fallback = fallback;
    }

    fn is_empty(&self) -> bool {
        self.out.candidates.is_empty()
    }
}

/// What jig's options so far say the rest of the line is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// A recipe to run, with its arguments.
    Run,
    /// `--help`: a module or recipe path, nothing more.
    Help,
    /// `--list`: a module path.
    List,
    /// A command that takes no path (`--dump`, `--init`...).
    Nothing,
}

/// Candidates for the word at index `current` of `words` (`words[0]` is
/// the program name; `current` may be one past the end for an empty word).
///
/// Offers jig's own options before the first module or recipe name, then
/// modules, recipes and aliases, then the chosen recipe's options and the
/// values of its parameters. With no schema only jig's options are known.
/// Never fails: anything it cannot make sense of yields no candidates.
pub fn complete(schema: Option<&Schema>, words: &[String], current: usize, choices: &ChoiceResolver) -> Completions {
    let word = words.get(current).map_or("", String::as_str);
    let prior = words.get(1..current.min(words.len())).unwrap_or(&[]);
    let mut found = Collector { current: word, out: Completions::default() };

    // Stage one: jig's own options, up to the first target.
    let mut used: Vec<&'static str> = Vec::new();
    let mut mode = Mode::Run;
    let mut after_dashes = false;
    let mut at = 0;
    while at < prior.len() {
        let arg = prior[at].as_str();
        at += 1;
        if arg == "--" {
            after_dashes = true;
            break;
        }
        // The option whose value is the next word, if this word ends with one.
        let mut awaiting: Option<&'static GlobalOpt> = None;
        if let Some(long) = arg.strip_prefix("--") {
            let (name, attached) = long.split_once('=').map_or((long, None), |(n, v)| (n, Some(v)));
            if let Some(global) = globals::by_long(name) {
                used.push(global.long);
                mode = mode_after(global, mode);
                awaiting = (global.value.is_some() && attached.is_none()).then_some(global);
            }
        } else if arg.len() > 1 && arg.starts_with('-') {
            let cluster = &arg[1..];
            for (i, short) in cluster.char_indices() {
                let Some(global) = globals::by_short(short) else { break };
                used.push(global.long);
                mode = mode_after(global, mode);
                if global.value.is_some() {
                    awaiting = cluster[i + short.len_utf8()..].is_empty().then_some(global);
                    break;
                }
            }
        } else {
            at -= 1;
            break;
        }
        if let Some(global) = awaiting {
            if at >= prior.len() {
                global_values(global, "", schema, &mut found);
                return found.out;
            }
            at += 1;
        }
    }
    let targets = &prior[at..];

    if targets.is_empty() && !after_dashes && word.starts_with('-') {
        if let Some((name, _)) = word.strip_prefix("--").and_then(|w| w.split_once('=')) {
            if let Some(global) = globals::by_long(name).filter(|g| g.value.is_some()) {
                global_values(global, &format!("--{name}="), schema, &mut found);
            }
        } else {
            for global in GLOBALS.iter().filter(|g| !used.contains(&g.long)) {
                found.add(format!("--{}", global.long), Some(global.help));
            }
            if !word.starts_with("--") {
                for global in GLOBALS.iter().filter(|g| !used.contains(&g.long)) {
                    if let Some(short) = global.short {
                        found.add(format!("-{short}"), Some(global.help));
                    }
                }
            }
        }
        return found.out;
    }
    let (Some(schema), true) = (schema, mode != Mode::Nothing) else {
        return found.out;
    };

    // Stage two: walk the targets through the modules to a recipe.
    let mut module = &schema.root;
    let mut recipe: Option<(&RecipeSchema, &[String])> = None;
    'targets: for (i, target) in targets.iter().enumerate() {
        if target.len() > 1 && target.starts_with('-') {
            // Only `--help` may follow a module, and nothing follows that.
            return found.out;
        }
        // `db::migrate` is `db migrate`.
        let parts = segments(target);
        for (k, part) in parts.iter().enumerate() {
            if let Some(found_recipe) = module.recipe(part) {
                if k + 1 < parts.len() {
                    return found.out;
                }
                recipe = Some((found_recipe, &targets[i + 1..]));
                break 'targets;
            }
            match module.module(part) {
                Some(child) => module = child,
                None => return found.out,
            }
        }
    }

    match recipe {
        Some((recipe, args)) if mode == Mode::Run => recipe_arguments(recipe, args, choices, &mut found),
        Some(_) => {}
        None if word.starts_with('-') && !after_dashes => {
            found.add("--help", Some("Print help"));
            found.add("-h", Some("Print help"));
        }
        // `db::mi`: complete inside the modules already named in the word.
        None => match word.rsplit_once("::") {
            Some((head, tail)) => {
                for part in segments(head) {
                    match module.module(part) {
                        Some(child) => module = child,
                        None => return found.out,
                    }
                }
                targets_in(module, mode == Mode::List, &format!("{head}::"), !tail.is_empty(), &mut found);
            }
            None => targets_in(module, mode == Mode::List, "", !word.is_empty(), &mut found),
        },
    }
    found.out
}

fn mode_after(global: &GlobalOpt, mode: Mode) -> Mode {
    match global.long {
        globals::HELP => Mode::Help,
        _ if mode == Mode::Help => Mode::Help,
        globals::LIST => Mode::List,
        globals::DUMP
        | globals::UI
        | globals::LSP
        | globals::INIT
        | globals::COMPLETIONS
        | globals::VERSION
        | globals::CHOOSE
        | globals::SHOW => Mode::Nothing,
        _ => mode,
    }
}

/// Values for one of jig's own options, each prefixed with `prefix`.
fn global_values(global: &GlobalOpt, prefix: &str, schema: Option<&Schema>, found: &mut Collector) {
    match global.long {
        globals::COLOR => ColorChoice::VALUES.iter().for_each(|v| found.add(format!("{prefix}{v}"), None)),
        globals::COMPLETIONS => Shell::ALL.iter().for_each(|s| found.add(format!("{prefix}{s}"), None)),
        globals::FILE => found.fallback(Fallback::Files),
        globals::SHOW => {
            fn walk(module: &ModuleSchema, prefix: &str, found: &mut Collector) {
                for recipe in module.recipes.iter().filter(|r| !r.private) {
                    found.add(format!("{prefix}{}", recipe.path.join("::")), recipe.summary());
                }
                module.modules.iter().filter(|m| !m.private).for_each(|child| walk(child, prefix, found));
            }
            if let Some(schema) = schema {
                walk(&schema.root, prefix, found);
            }
        }
        _ => {}
    }
}

/// Recipes, modules and (once something is `typed`) aliases of `module`,
/// each with `prefix` in front. Private recipes and modules and hidden
/// aliases are offered only when something is typed and nothing public
/// matches it.
fn targets_in(module: &ModuleSchema, modules_only: bool, prefix: &str, typed: bool, found: &mut Collector) {
    let recipes = || module.recipes.iter().filter(|_| !modules_only);
    let child_summary = |child: &ModuleSchema| child.summary().unwrap_or("module").to_string();
    for recipe in recipes().filter(|r| !r.private) {
        found.add(format!("{prefix}{}", recipe.name), recipe.summary());
    }
    for child in module.modules.iter().filter(|m| !m.private) {
        found.add(format!("{prefix}{}", child.name), Some(&child_summary(child)));
    }
    if typed {
        for recipe in recipes().filter(|r| !r.private) {
            for alias in &recipe.aliases {
                found.add(format!("{prefix}{alias}"), Some(&format!("alias for {}", recipe.name)));
            }
        }
    }
    if typed && found.is_empty() {
        for recipe in recipes() {
            if recipe.private {
                found.add(format!("{prefix}{}", recipe.name), recipe.summary());
            }
            for alias in &recipe.hidden_aliases {
                found.add(format!("{prefix}{alias}"), Some(&format!("alias for {}", recipe.name)));
            }
        }
        for child in module.modules.iter().filter(|m| m.private) {
            found.add(format!("{prefix}{}", child.name), Some(&child_summary(child)));
        }
    }
}

fn is_negative_number(word: &str) -> bool {
    word.len() > 1 && word.starts_with('-') && word.parse::<f64>().is_ok()
}

/// `--name` or `--no-name` to the parameter it sets.
fn long_option<'a>(recipe: &'a RecipeSchema, name: &str) -> Option<&'a ParamSchema> {
    recipe.options().find(|p| p.name == name || negation_id(recipe, p).as_deref() == Some(name))
}

fn summary(p: &ParamSchema) -> Option<&str> {
    p.doc.as_deref().and_then(|d| d.lines().next()).map(str::trim).filter(|d| !d.is_empty())
}

/// Complete inside a recipe's arguments, given the words already there.
fn recipe_arguments(recipe: &RecipeSchema, args: &[String], choices: &ChoiceResolver, found: &mut Collector) {
    let mut used: BTreeSet<&str> = BTreeSet::new();
    let mut pending: Option<&ParamSchema> = None;
    let mut positionals = 0;
    let mut after_dashes = false;
    for arg in args {
        if pending.take().is_some() {
            continue;
        }
        if after_dashes || is_negative_number(arg) {
            positionals += 1;
        } else if arg == "--" {
            after_dashes = true;
        } else if let Some(long) = arg.strip_prefix("--") {
            let (name, attached) = long.split_once('=').map_or((long, None), |(n, v)| (n, Some(v)));
            if let Some(p) = long_option(recipe, name) {
                used.insert(p.name.as_str());
                if !p.is_flag() && attached.is_none() {
                    pending = Some(p);
                }
            }
        } else if arg.len() > 1 && arg.starts_with('-') {
            let cluster = &arg[1..];
            for (i, short) in cluster.char_indices() {
                let Some(p) = recipe.options().find(|p| p.short() == Some(short)) else { break };
                used.insert(p.name.as_str());
                if !p.is_flag() {
                    if cluster[i + short.len_utf8()..].is_empty() {
                        pending = Some(p);
                    }
                    break;
                }
            }
        } else {
            positionals += 1;
        }
    }

    let word = found.current;
    if let Some(p) = pending {
        return values(recipe, p, "", choices, found);
    }
    if !after_dashes {
        if let Some((name, _)) = word.strip_prefix("--").and_then(|w| w.split_once('=')) {
            if let Some(p) = long_option(recipe, name) {
                let prefix = format!("--{name}=");
                if p.is_flag() {
                    found.add(format!("{prefix}true"), None);
                    found.add(format!("{prefix}false"), None);
                } else {
                    values(recipe, p, &prefix, choices, found);
                }
            }
            return;
        }
        if word.starts_with('-') && !is_negative_number(word) {
            return options(recipe, &used, found);
        }
    }
    let all: Vec<&ParamSchema> = recipe.positionals().collect();
    match all.get(positionals).or_else(|| all.last().filter(|p| p.ty.is_list())) {
        Some(p) => values(recipe, p, "", choices, found),
        // Nothing positional is left to give: the options are what remains.
        None if word.is_empty() && !after_dashes => options(recipe, &used, found),
        None => {}
    }
}

/// A recipe's options that can still be given.
fn options(recipe: &RecipeSchema, used: &BTreeSet<&str>, found: &mut Collector) {
    let available = || recipe.options().filter(|p| p.ty.is_list() || !used.contains(p.name.as_str()));
    for p in available() {
        found.add(format!("--{}", p.name), summary(p));
        if let Some(negation) = negation_id(recipe, p) {
            found.add(format!("--{negation}"), summary(p));
        }
    }
    found.add("--help", Some("Print help"));
    if found.current.starts_with('-') && !found.current.starts_with("--") {
        for p in available() {
            if let Some(short) = p.short() {
                found.add(format!("-{short}"), summary(p));
            }
        }
        found.add("-h", Some("Print help"));
    }
}

/// The values a parameter can take, each prefixed with `prefix`.
fn values(recipe: &RecipeSchema, p: &ParamSchema, prefix: &str, choices: &ChoiceResolver, found: &mut Collector) {
    match p.ty.item() {
        Type::Enum { values } => values.iter().for_each(|v| found.add(format!("{prefix}{v}"), None)),
        Type::Bool => ["true", "false"].iter().for_each(|v| found.add(format!("{prefix}{v}"), None)),
        // A failing choices command means no candidates, never an error.
        Type::Choices { .. } => {
            for value in choices(&recipe.path, &p.name).unwrap_or_default() {
                found.add(format!("{prefix}{value}"), None);
            }
        }
        Type::Path { must: PathKind::Dir } => found.fallback(Fallback::Dirs),
        Type::Path { .. } => found.fallback(Fallback::Files),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &[&str]) -> Vec<String> {
        line.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn bash_words_are_rejoined_at_equals_and_colons() {
        let rejoin = |line: &[&str], current: usize| rejoin_bash_words(&words(line), current);
        // Nothing to do.
        assert_eq!(rejoin(&["jig", "deploy", "pr"], 2), (words(&["jig", "deploy", "pr"]), 2, 0));
        // `--env=st`: complete `st`, strip `--env=`.
        assert_eq!(rejoin(&["jig", "deploy", "--env", "=", "st"], 4), (words(&["jig", "deploy", "--env=st"]), 2, 6));
        // `--env=` with the cursor right after the `=`: bash's word is `=`.
        assert_eq!(rejoin(&["jig", "deploy", "--env", "="], 3), (words(&["jig", "deploy", "--env="]), 2, 6));
        // ...or, defensively, an empty word after it.
        assert_eq!(rejoin(&["jig", "deploy", "--env", "="], 4), (words(&["jig", "deploy", "--env="]), 2, 6));
        // `--show db::mi`.
        assert_eq!(rejoin(&["jig", "--show", "db", "::", "mi"], 4), (words(&["jig", "--show", "db::mi"]), 2, 4));
        // Words after a rejoined one keep their place; the cursor follows.
        assert_eq!(
            rejoin(&["jig", "deploy", "--env", "=", "prod", "-r"], 5),
            (words(&["jig", "deploy", "--env=prod", "-r"]), 3, 0)
        );
        // The cursor on a new word at the end.
        assert_eq!(rejoin(&["jig", "deploy"], 2), (words(&["jig", "deploy"]), 2, 0));
        // A user who took `:` out of COMP_WORDBREAKS gets no stripping.
        assert_eq!(rejoin(&["jig", "--show", "db::mi"], 2), (words(&["jig", "--show", "db::mi"]), 2, 0));
        // The program name is never glued to.
        assert_eq!(rejoin(&["jig", "=", "x"], 2), (words(&["jig", "=", "x"]), 2, 0));
    }

    #[test]
    fn unquoting_removes_quotes_and_expands_nothing() {
        let plain = |raw: &str| unquote(raw, false);
        assert_eq!(plain("deploy"), ("deploy".into(), None));
        assert_eq!(plain("two\\ words"), ("two words".into(), None));
        assert_eq!(plain("'two words'"), ("two words".into(), None));
        assert_eq!(plain("\"two words\""), ("two words".into(), None));
        assert_eq!(plain("a'b c'\"d e\"f\\ g"), ("ab cd ef g".into(), None));
        // Nothing is expanded or run.
        assert_eq!(plain("$HOME/$(rm -rf x)`id`"), ("$HOME/$(rm -rf x)`id`".into(), None));
        assert_eq!(plain("\"$HOME \\$x \\\" \\\\ \\n\""), ("$HOME $x \" \\ \\n".into(), None));
        assert_eq!(plain("'it'\\''s'"), ("it's".into(), None));
        assert_eq!(plain("$'a\\tb\\'c\\\\'"), ("a\tb'c\\".into(), None));
        // A quote left open: its kind, and where its content starts.
        assert_eq!(plain("'fea"), ("fea".into(), Some((Quote::Single, 1))));
        assert_eq!(plain("\"fea"), ("fea".into(), Some((Quote::Double, 1))));
        assert_eq!(plain("--branch=\"fea ture"), ("--branch=fea ture".into(), Some((Quote::Double, 10))));
        assert_eq!(plain("ab'cd"), ("abcd".into(), Some((Quote::Single, 3))));
        assert_eq!(plain("$'x"), ("x".into(), Some((Quote::Ansi, 2))));
        assert_eq!(plain("'done'\"open"), ("doneopen".into(), Some((Quote::Double, 7))));
        assert_eq!(plain("trailing\\"), ("trailing".into(), None));
        assert_eq!(plain(""), (String::new(), None));
        // Fish: escapes work inside single quotes, and `$'` is nothing special.
        assert_eq!(unquote("'it\\'s'", true), ("it's".into(), None));
        assert_eq!(unquote("'it\\'s'", false), ("it\\s".into(), Some((Quote::Single, 7))));
        assert_eq!(unquote("$'x'", true), ("$x".into(), None));
    }

    #[test]
    fn escaping_for_bash_by_quoting_context() {
        let hostile = "x;touch${IFS}PWNED `id` $(id) 'q' \"d\" \\ !! ~ * # & | > é";
        assert_eq!(
            escape_for_bash(hostile, Quote::None),
            "x\\;touch\\$\\{IFS\\}PWNED\\ \\`id\\`\\ \\$\\(id\\)\\ \\'q\\'\\ \\\"d\\\"\\ \\\\\\ \\!\\!\\ \\~\\ \\*\\ \\#\\ \\&\\ \\|\\ \\>\\ é"
        );
        assert_eq!(
            escape_for_bash(hostile, Quote::Single),
            "x;touch${IFS}PWNED `id` $(id) '\\''q'\\'' \"d\" \\ !! ~ * # & | > é"
        );
        assert_eq!(
            escape_for_bash(hostile, Quote::Double),
            "x;touch\\${IFS}PWNED \\`id\\` \\$(id) 'q' \\\"d\\\" \\\\ \"'!'\"\"'!'\" ~ * # & | > é"
        );
        assert_eq!(escape_for_bash("a'b\\c", Quote::Ansi), "a\\'b\\\\c");
        // What needs nothing gets nothing.
        for quote in [Quote::None, Quote::Single, Quote::Double, Quote::Ansi] {
            assert_eq!(escape_for_bash("feature/x-1.2_3@v=a:b,c%d+e", quote), "feature/x-1.2_3@v=a:b,c%d+e");
        }
        // Escaping and unquoting are inverses, in every context.
        for (quote, open, close) in
            [(Quote::None, "", ""), (Quote::Single, "'", "'"), (Quote::Double, "\"", "\""), (Quote::Ansi, "$'", "'")]
        {
            let line = format!("{open}{}{close}", escape_for_bash(hostile, quote));
            assert_eq!(unquote(&line, false), (hostile.to_string(), None), "{quote:?}: {line}");
        }
    }

    #[test]
    fn requests_parse_strictly_and_silently() {
        let request = CompletionRequest::from_args(&words(&["zsh", "2", "--", "jig", "deploy", "pr"])).unwrap();
        assert_eq!((request.shell, request.current, request.words.len()), (Shell::Zsh, 2, 3));
        assert!(CompletionRequest::from_args(&words(&["zsh", "2", "jig"])).is_none());
        assert!(CompletionRequest::from_args(&words(&["tcsh", "2", "--", "jig"])).is_none());
        assert!(CompletionRequest::from_args(&words(&["zsh", "two", "--", "jig"])).is_none());
        assert!(CompletionRequest::from_args(&[]).is_none());
        // No words at all is fine: there is simply nothing typed.
        assert!(CompletionRequest::from_args(&words(&["fish", "0", "--"])).is_some());
    }

    #[test]
    fn rendering_per_shell() {
        let completions = Completions {
            candidates: vec![
                Candidate { value: "deploy".into(), description: Some("Deploy a release\nto an environment".into()) },
                Candidate { value: "db::migrate".into(), description: Some("Apply: pending\tmigrations".into()) },
                Candidate { value: "plain".into(), description: None },
                Candidate { value: "two\nlines".into(), description: None },
                Candidate { value: String::new(), description: None },
            ],
            fallback: Fallback::Files,
        };
        assert_eq!(render_completions(&completions, Shell::Bash), "files\ndeploy\ndb::migrate\nplain\n");
        // A control character anywhere rules a candidate out, for every shell.
        let hostile = Completions {
            candidates: ["ok", "bell\x07", "esc\x1b[2J", "cr\rx", "tab\tx", "del\x7f", "c1\u{9b}x"]
                .map(|value| Candidate { value: value.into(), description: Some("has \x1b[31m colour".into()) })
                .to_vec(),
            fallback: Fallback::None,
        };
        assert_eq!(render_completions(&hostile, Shell::Bash), "none\nok\n");
        assert_eq!(render_completions(&hostile, Shell::Zsh), "none\nok:has \u{fffd}[31m colour\n");
        assert_eq!(render_completions(&hostile, Shell::Fish), "none\nok\thas \u{fffd}[31m colour\n");
        assert_eq!(
            render_completions(&completions, Shell::Zsh),
            "files\ndeploy:Deploy a release\ndb\\:\\:migrate:Apply: pending    migrations\nplain\n"
        );
        assert_eq!(
            render_completions(&completions, Shell::Fish),
            "files\ndeploy\tDeploy a release\ndb::migrate\tApply: pending    migrations\nplain\n"
        );
        assert_eq!(render_completions(&Completions::default(), Shell::Zsh), "none\n");
        assert_eq!(
            render_completions(&Completions { fallback: Fallback::Dirs, ..Completions::default() }, Shell::Bash),
            "dirs\n"
        );
    }

    #[test]
    fn shells_parse_and_print() {
        assert_eq!("bash".parse(), Ok(Shell::Bash));
        assert_eq!("zsh".parse(), Ok(Shell::Zsh));
        assert_eq!("fish".parse(), Ok(Shell::Fish));
        assert!("Bash".parse::<Shell>().is_err());
        assert_eq!(Shell::ALL.map(|s| s.to_string()), ["bash", "zsh", "fish"]);
    }

    #[test]
    fn scripts_name_the_program() {
        let ctx = Context::plain(80);
        for shell in Shell::ALL {
            let script = render_completion_script(shell.name(), &ctx).unwrap();
            assert!(script.contains(&format!("jig --complete {shell} ")), "{script}");
            assert!(!script.contains("{program}") && !script.contains("{function}"), "{script}");
        }
        let odd = Context { program: "my-jig".into(), ..Context::plain(80) };
        let script = render_completion_script("bash", &odd).unwrap();
        assert!(
            script.contains("_my_jig() {")
                && script.contains("complete -o nosort -F _my_jig my-jig 2>/dev/null || complete -F _my_jig my-jig\n"),
            "{script}"
        );
    }

    #[test]
    fn an_unknown_shell_lists_the_supported_ones() {
        let err = render_completion_script("fihs", &Context::plain(80)).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert_eq!(
            err.rendered(),
            "error: invalid value for `--completions <SHELL>`: expected one of bash, zsh,\n       fish, got `fihs`\n\n  \
             tip: did you mean `fish`?\n\nUsage: jig [OPTIONS] <RECIPE> [ARGS]...\n       jig [OPTIONS] <MODULE> [RECIPE] [ARGS]...\n\n\
             For more information, try `jig --help`.\n"
        );
        assert!(
            !render_completion_script("powershell", &Context::plain(80))
                .unwrap_err()
                .rendered()
                .contains("did you mean")
        );
    }
}
