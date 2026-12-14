# jig design reference

jig is a command runner in the spirit of `just`, with typed parameters. One
typed description of each recipe drives the CLI (flags, help, completion), a
web UI (forms) and a JSON API.

Priorities, in order: an excellent CLI experience, then the web UI.

## 1. Language

A project has a root file named `jigfile` (also accepted: `Jigfile`,
`.jigfile`), found by searching upward from the working directory. Modules
live in `<name>.jig`, `<name>/mod.jig` or `<name>/jigfile`.

```jig
set shell := ["bash", "-euo", "pipefail", "-c"]

version := `git describe --tags --always`

# Database tasks
mod db

# Deploy a release to an environment
[group("deploy")]
[confirm("Deploy {{version}} to {{env}}?")]
[example("jig deploy prod --replicas 4 --dry-run")]
deploy(
    env: "dev" | "staging" | "prod",          # Target environment
    --replicas -r: int(1..16) = 2,            # Instances to run
    --tag -t: [string] = [],                  # Extra image tags (repeatable)
    --token: secret = env("DEPLOY_TOKEN"),    # API token
    --dry-run,                                # Print the plan, change nothing
): (build --release) test
    ./scripts/deploy "$env" {{--replicas}} {{--tag}} {{--dry-run}}
```

`examples/demo/` holds a larger file exercising every feature.

### 1.1 Lexical structure

- UTF-8 text. Lines end with `\n` or `\r\n`.
- `#` starts a comment that runs to the end of the line (outside strings,
  backticks and recipe bodies).
- Identifiers: `[A-Za-z_][A-Za-z0-9_-]*`. Kebab-case is normal. There is no
  infix minus operator, so `dry-run` is always one identifier.
- Keywords, reserved only where they are meaningful: `set`, `mod`, `import`,
  `alias`, `export`, `if`, `else`, `true`, `false`.
- Integers `42`, `-7`; floats `1.5`, `-0.25`.
- Strings: `"..."` with escapes `\n \t \r \\ \" \{` and `{{expr}}`
  interpolation; `'...'` is raw with no escapes and no interpolation. Strings
  may span lines.
- Backticks: `` `command` `` runs the command with the module's shell in the
  module's directory and yields its stdout with one trailing newline removed.
  `{{expr}}` inside backticks is interpolated as in a body (see 1.7).
  Backticks have no escape sequences; `{{{{` is a literal `{{`.
- A `-` directly followed by a digit is always a negative number literal.
- An unknown escape in a double-quoted string is an error. `\r\n` is read as
  `\n` everywhere.
- Top-level items start in column one. Newlines are insignificant inside
  `( )`, `[ ]`, the `{ }` of an `if`, and `{{ }}` in strings and backticks.

### 1.2 Items

| Item | Syntax |
|---|---|
| Setting | `set name` or `set name := expr` |
| Variable | `name := expr` or `export name := expr` |
| Alias | `alias name := recipe` |
| Module | `mod name` or `mod name "path"` |
| Import | `import "path"` (items are added to the importing module) |
| Recipe | see 1.3 |

Settings: `shell` (list of strings, default `["sh", "-eu", "-c"]`),
`dotenv` (`true` loads `.env` from the module's directory, or a path string),
`export` (export every variable to recipe environments). An unknown setting
is an error, as is setting one twice. Values must be constants. Settings
apply only to the module that declares them: child modules do not inherit
them, and settings in an imported file apply to the importing module.

`set dotenv` loads `.env` from the module's directory if it exists; a path
string is relative to that directory and must exist. Dotenv values never
override variables already in jig's environment. They are visible to
`env()`, to backticks and to scripts.

Variables are evaluated lazily, at most once per run, and only when used.
Reference cycles are an error. Each module has its own variable scope;
modules do not see each other's variables.

A doc comment is the run of `#` comment lines directly above an item (above
its attributes, if any) with no blank line between. The leading `#` and one
following space are stripped.

### 1.3 Recipes

```
recipe     := doc? attribute* NAME params? ":" dependency* NEWLINE body?
params     := "(" (param ("," param)* ","?)? ")"
param      := positional | option
positional := NAME (":" type)? ("=" expr)?
option     := "--" NAME ("-" LETTER)? (":" type)? ("=" expr)?
attribute  := "[" attr ("," attr)* "]"
attr       := NAME ("(" expr ("," expr)* ")")?
dependency := path | "(" path dep-arg* ")"
path       := NAME ("::" NAME)*
dep-arg    := expr | "--" NAME ("=" expr)?
```

Parameter rules:

- A bare name is a positional; a `--name` is an option, optionally with a
  one-letter short form (`--jobs -j`).
- With no type, a positional is `string` and an option is `bool` (a flag).
- With no default a parameter is required, except that a `bool` option
  defaults to `false`. A list with no default needs at least one value.
- A `bool` option whose default is `true` (or is not a constant) is
  *negatable*: it also accepts `--no-<name>`.
- A list positional must be the last positional. A list option is repeatable
  (`-t a -t b`). Lists of `bool` and nested lists are not allowed.
- Required positionals may not follow optional ones.
- Defaults may refer to module variables and to parameters declared earlier.
  They are evaluated only when the value was not supplied.
- Parameter docs: comment lines directly above the parameter inside the
  parentheses, or a trailing comment on the line where the parameter ends.
- The names `help` and `h` are reserved.
- Each parameter is exported to the script as an environment variable named
  after the parameter with `-` replaced by `_` (`--dry-run` is `$dry_run`).
  Names that would change how the script's shell behaves are rejected, for
  parameters and for exported variables: `PATH`, `HOME`, `PWD`, `IFS`,
  `SHELL`, `BASH_ENV`, `ENV`, `PS4`, `PROMPT_COMMAND`, `SHELLOPTS`,
  `BASHOPTS`, `CDPATH`, `TMPDIR` and anything starting `LD_` or `DYLD_`;
  under zsh also `path`, `cdpath`, `fpath`, `manpath`, `status`, `argv` and
  `pipestatus`. Names starting `__jig_` are reserved for jig (1.7).

Attributes:

| Attribute | Applies to | Meaning |
|---|---|---|
| `group("name")` | recipe, mod | Help heading to list it under |
| `private` | recipe, mod, alias | Hidden from help, lists and completion; still runnable. A leading `_` in a name has no special meaning |
| `default` | recipe | Run when its module is invoked with no recipe |
| `confirm` / `confirm("msg")` | recipe | Ask before running |
| `example("cmd")` / `example("cmd", "description")` | recipe | Shown in help; repeatable |
| `doc("text")` | recipe, mod | Overrides the doc comment |
| `no-cd` | recipe | Run in the invocation directory, not the module's |

An unknown attribute is an error with a did-you-mean suggestion. At most one
recipe per module may be `default`, and it must be runnable with no arguments.

Dependencies run before the recipe, in order, depth first. A dependency with
the same recipe and the same bound arguments runs once per invocation.
Arguments use command-line shape: `(build --release)`, `(push --tag version)`,
`(deploy "prod" --replicas=4)`. Values are expressions, so `version` there is
a variable and `"prod"` a literal. Cycles are an error.

- A target is resolved from the declaring module downward (`db::migrate`);
  there is no way to name a parent's recipe. An alias is a valid target.
- A flag never takes the following word; a non-bool `--opt` takes the next
  word or `=expr`. `--no-x` negates a negatable flag.
- "Same bound arguments" compares every parameter after defaults are
  applied, and includes the recipe named on the command line.

### 1.4 Body

The body is every following line that is indented or blank, up to the first
non-blank line starting in column one. The first body line sets the
indentation, which is stripped from every line; a shallower non-blank line is
an error. Leading and trailing blank lines are dropped. A recipe may have no
body. A comment in column one ends the body. An interpolation in a body must
close on the line it opens on.

The whole body is run as **one script**, not line by line:

- Normally: `<shell...> <script>`, e.g. `sh -eu -c '<script>'`.
- If the first line as written starts with `#!`, the script is written to a
  temporary executable file and run directly, so any interpreter works. The
  file goes in `$XDG_RUNTIME_DIR/jig` when that is a private directory of
  the user, otherwise in the system temporary directory, and is removed
  afterwards.

Interpolations in the body:

| Form | Meaning |
|---|---|
| `{{expr}}` | The value, as data (1.7). POSIX shells only |
| `{{{expr}}}` | The value verbatim, no quoting, in any interpreter |
| `{{--name}}` | Forward an option of this recipe (1.7). POSIX shells only |
| `{{{{` | A literal `{{` |

### 1.5 Types

| Syntax | Meaning |
|---|---|
| `string` | Any text |
| `int`, `int(1..16)`, `int(1..)`, `int(..16)` | Integer; bounds inclusive |
| `float`, `float(0.0..1.0)` | Finite number; bounds inclusive |
| `bool` | `true` / `false`; as an option it is a flag |
| `path`, `path(exists)`, `path(file)`, `path(dir)` | Filesystem path, relative to the invocation directory |
| `secret` | Text that is never echoed or interpolated |
| `"a" \| "b" \| "c"` | One of the listed strings |
| ``choices(expr)`` | One of the values of `expr`: a list, or a string split into lines (typically a backtick) |
| `[T]` | List of `T` |

A `secret` parameter may not be referenced in any expression or
interpolation; it is available only as its environment variable.

A relative `path` given on the command line is checked against the
invocation directory, and is passed to the script as an absolute path when
the recipe runs in a different directory. Path defaults and paths in
dependency arguments are relative to the recipe's working directory. An
empty path that comes from the parameter's own default skips existence
checks (the idiom for an optional path); an empty path supplied by the
caller does not. A relative path that starts with `-` gets `./` in front, so
a command never reads it as an option.

A `choices(expr)` expression may use module variables and functions but not
parameters. A string result is split into trimmed, non-empty lines.

### 1.6 Expressions

```
expr    := or
or      := and ("||" and)*
and     := cmp ("&&" cmp)*
cmp     := add (("==" | "!=") add)?
add     := unary (("+" | "/") unary)*
unary   := "!" unary | primary
primary := STRING | INT | FLOAT | "true" | "false" | BACKTICK
         | "[" (expr ("," expr)* ","?)? "]"
         | NAME | NAME "(" (expr ("," expr)*)? ")"
         | "(" expr ")"
         | "if" expr "{" expr "}" "else" ("{" expr "}" | if-expr)
```

- `+`: adds numbers, concatenates lists, otherwise concatenates text forms.
- `/`: joins two paths with a single `/`.
- `==`, `!=` compare values; `&&`, `||`, `!` and `if` require booleans.
- Values are `bool`, `int`, `float`, `string` and lists.

Built-in functions:

| Function | Result |
|---|---|
| `env(name)` | Environment variable; error if unset |
| `env(name, default)` | Environment variable or `default` |
| `os()`, `arch()` | `linux` / `macos` / `windows`; `x86_64` / `aarch64` |
| `num_cpus()` | Available parallelism |
| `jigfile()`, `jigfile_dir()` | Root jigfile and its directory |
| `module_dir()` | Directory of the current module's file |
| `invocation_dir()` | Directory jig was invoked from |
| `join(a, b, ...)`, `parent_dir(p)`, `file_name(p)`, `file_stem(p)`, `extension(p)`, `absolute_path(p)` | Path helpers |
| `path_exists(p)` | Bool |
| `trim(s)`, `uppercase(s)`, `lowercase(s)`, `replace(s, from, to)`, `quote(s)` | String helpers; `quote` always shell-quotes |
| `lines(s)`, `split(s, sep)`, `join_list(list, sep)`, `len(x)` | List helpers |
| `error(message)` | Abort with a message |

An unknown function or variable is an error with a did-you-mean suggestion.

### 1.7 Interpolation and forwarding

A value inserted with `{{expr}}` is data: the script's shell must read it as
text and never as code. jig therefore never writes a value into the script.
It puts the value in an environment variable and writes a reference to that
variable:

```
greet(name):                      # jig greet '$(id)'
    echo "hello {{name}}"         # runs: echo "hello ${__jig_name}"
```

A shell does not re-read a variable's contents as code when it expands it,
so the value cannot run whatever it contains. `--dry-run` and `--trace` show
the script as it is run, followed by the variables and their values.

**Which interpreter.** The interpreter is the first word of the module's
`shell`, or the program on the body's `#!` line (looking through `env`).
Only the base name counts and a version suffix is dropped (`bash5`,
`zsh-5.9`). `sh`, `bash`, `dash`, `ash`, `ksh`, `mksh` and `zsh` are the
POSIX family. For any other interpreter (fish, Python, ...) `{{expr}}` and
`{{--name}}` are load errors: read the value from the parameter's own
environment variable, or insert it verbatim with `{{{expr}}}`.

**Variables.** Every name starts with `__jig_`, a prefix parameters and
exported variables may not use.

- A bare name is named after itself: `{{homelab}}` is `__jig_homelab`,
  `{{dry-run}}` is `__jig_dry_run`. Using it again reuses the variable.
- Any other expression is numbered in order of appearance: `__jig_1`,
  `__jig_2`, ...
- A list that becomes several words has one variable per item:
  `__jig_tag_1`, `__jig_tag_2`, ...
- The parameter's own variable (`$name`) is not used, so a script that
  assigns to `name` does not change what `{{name}}` means.

**What is written**, by the place the interpolation is in:

| Place | Written | A list |
|---|---|---|
| A word (outside quotes) | `"${__jig_x}"` | One word per item; nothing when empty (`''` when it touches other text) |
| An assignment (`v={{x}}`) | `"${__jig_x}"` | Items joined by a space |
| Inside `"..."` or an unquoted here-document | `${__jig_x}` | Items joined by a space |
| Inside `'...'` | `'"${__jig_x}"'` | Items joined by a space |
| A comment | `"${__jig_x}"` | Items joined by a space |
| The default of `${name:-...}` and its kin | as a word, or as inside quotes | Items joined by a space |

`$(...)` starts again at a word. jig reads the body the way the shell will
to tell these places apart.

**Places a shell evaluates.** In arithmetic and a few related places a
shell evaluates a variable's contents as an expression, so a reference
alone protects nothing there. `{{expr}}` is accepted in them only when jig
can tell from the jigfile that the value is an integer: an `int` parameter,
an integer literal, `len(...)`, `num_cpus()`, sums of those, an `if` whose
branches are both integers, or a variable defined that way. A string, a
`float`, a list, an enum of digits, a backtick and `env()` are not. The
value is checked again when the recipe runs.

| Place | Written |
|---|---|
| `$((...))`, `((...))`, `for ((...))`, `let`, as an operand of its own | `__jig_n` (the bare name, which every shell reads as a number) |
| A whole subscript or key: `name[{{n}}]=`, `arr=([{{n}}]=v)` | `${__jig_n}` |
| An operand of `-eq`, `-lt` and the other number tests or of `-t` in `[[ ... ]]`; the count of zsh's `repeat` | `"${__jig_n}"` |
| The whole value assigned to a numeric variable (`COLUMNS={{n}}`) or one declared with `-i` | `"${__jig_n}"` |
| The whole target of `>&` or `<&` (`2>&{{fd}}`, `exec 3<&{{fd}}`) | `"${__jig_n}"` |

An integer is still refused where the script would change jig's variable
or read a different one (`{{n}}++`, `{{n}} = 1`, `2{{n}}`, `16#{{n}}`), and
where it is quoted or only part of a subscript, operand, value or target.

The target of `>&` and `<&` is one of these places because it is the
number of a file descriptor, and because of what bash before 5.3 does with
anything else: it reads `>&word` (and `1>&word`) as `&>word` and expands
the word a second time, which runs a command substitution that a value
holds. Anything but an integer is refused in such a target however it is
written there: alone, as part of a word, quoted, in a default word or
inside a `$(...)` whose output is the target. To send output to a file
named by a value, write `>{{file}} 2>&1`. The targets of `>`, `>>`, `>|`,
`<`, `<>`, `&>`, `&>>` and `<<<` are expanded once and take any value.

**Load errors.** `{{expr}}` is always refused where a reference would not
be expanded, and where jig cannot follow the script:

- inside `${...}` other than a default word; names given to `export`,
  `declare`, `unset` and the like, and the operand of `-v`; extended glob
  parentheses;
- a here-document with a quoted delimiter, `$'...'`, and directly after an
  unescaped backslash, `$` or special parameter (`$$`, `$?`, ...);
- inside `` `...` ``, and anywhere after a construct jig cannot follow with
  certainty. The message names the construct.

In a place a shell evaluates and in the target of `>&` or `<&`, an
interpolation that is not an integer by its type is a load error as well,
and the message names the place.

`{{{expr}}}` is never refused: the text is inserted exactly as it is, and
the jigfile's author is responsible for it. A raw interpolation that inserts
a quote character changes how the rest of the body reads, which jig does
not see.

`{{--name}}` forwards the named option of the current recipe, and is allowed
only as a word:

- `bool`: `--name` when true, nothing when false. A negatable flag forwards
  `--no-name` when false.
- Scalar: `--name "${__jig_name}"`, or nothing when the value is `""`.
- List: `--name "${__jig_name_1}" --name "${__jig_name_2}"` and so on.

`{{expr}}` inside a double-quoted *string literal* of the jig language is
plain text substitution.

**Limits.**

- A value handed to something that evaluates its input is evaluated by it:
  `eval`, `trap`, `sh -c "..."`, `ssh host "..."`, a here-document fed to
  `sh` or `psql`. Validate such a value in the body, give the parameter a
  narrow type (`int`, an enum), or quote it for that second reader with
  `quote()`.
- zsh evaluates the numeric arguments of builtins (`exit {{code}}`,
  `shift`, `printf '%d'`). Type such a parameter `int`.
- A value the script copies into its own variable and then uses in
  arithmetic (`n={{v}}; [[ $n -le 5 ]]`) is evaluated there. In the same
  way, bash before 5.3 expands a second time what such a variable holds
  as the target of `>&` (`f={{v}}; echo hi >&"$f"`): write
  `>"$f" 2>&1`.
- If jig misjudges a place, the worst outcomes are a value that comes out
  wrong (split into words, or the variable's name printed), and in one
  case more: a reference jig believed to be inside double quotes that the
  shell reads at the start of a command is split into words and run as a
  command with arguments (no shell syntax in it is interpreted). No such
  misjudgement is known.
- A string value that starts with `-` is still an option to the command
  that receives it. Put `--` before positionals in the body.
- zsh cannot represent the smallest 64-bit integer
  (-9223372036854775808) and computes with a wrong number.
- dash before 0.5.13 keeps `OPTIND` as a 32-bit number and stops with
  `Illegal number` when it is assigned a negative integer or one above
  2147483647.
- One value may be at most 128 KiB on Linux (the kernel's limit for an
  environment string).
- Tested against bash 5.2 and 5.3 (also as `sh`), zsh 5.9, dash 0.5.12
  and 0.5.13 (also as `sh`) and busybox ash 1.36 with their default
  options. ksh, mksh and bash 3.2 are untested.

### 1.8 Running a recipe

1. Bind parameters: supplied values, else defaults; a missing required
   parameter is an error.
2. Validate every value against its type, including path existence and
   `choices` membership.
3. If the recipe is `[confirm]`, ask the event sink; stop if declined.
4. Run dependencies.
5. Render the body and run it with the parameters, exported variables and
   dotenv values in the environment. The working directory is the directory
   of the file that defines the recipe (or the invocation directory with
   `[no-cd]`).
6. A non-zero exit stops the run. jig exits with that code.

Environment precedence, lowest first: jig's own environment, dotenv values
(for names not already set), exported variables, parameters. Backticks see
dotenv values but not exported variables or parameters.

A declined confirmation is an error (exit code 1). Bad argument values,
including missing paths and values outside a `choices` set, are usage
errors (exit code 2) reported before anything runs. While a script runs, jig
ignores Ctrl-C itself: the terminal delivers the interrupt to the script,
and the script's exit decides the outcome (normally exit code 130). On
SIGTERM or SIGHUP jig stops the script and exits with 128 plus the signal
number; when jig leads its process group the whole group is signalled, so
the script's own children stop too.

## 2. Command line

```
jig [GLOBAL OPTIONS] [MODULE...] [RECIPE] [RECIPE ARGS...]
```

Recipes own the whole bare namespace; jig's own commands are options, and
are only recognised before the first recipe or module name:

| Option | Meaning |
|---|---|
| `-f, --file <PATH>` | Use this jigfile |
| `-l, --list` | List recipes, grouped |
| `-h` / `--help` | Short / long help for jig, a module or a recipe |
| `-V, --version` | Version |
| `--color <auto\|always\|never>` | Colour; `auto` honours `NO_COLOR`, `CLICOLOR_FORCE` and whether the stream is a terminal |
| `-n, --dry-run` | Print the scripts that would run |
| `-x, --trace` | Print each script before running it |
| `-q, --quiet` | Suppress jig's own output |
| `-y, --yes` | Answer yes to `[confirm]` |
| `--dump` | Print the schema as JSON |
| `--show <RECIPE>` | Print a recipe's source |
| `--ui`, `--port <N>`, `--no-open` | Serve the web UI |
| `--lsp` | Serve diagnostics to an editor over the Language Server Protocol |
| `--choose` | Pick a recipe from a fuzzy-filtered list |
| `--completions <SHELL>` | Print a completion script for `bash`, `zsh` or `fish` |
| `--init` | Write a starter jigfile |

Behaviour:

- Bare `jig` runs the root module's `[default]` recipe if there is one, and
  otherwise prints the overview. `jig db` does the same for module `db`.
- `jig <recipe> -h` and `--help` print that recipe's help. `-h` is compact;
  `--help` adds long descriptions, examples, dependencies and source
  location.
- Options and positionals may be interleaved; `--` ends option parsing.
- `jig db::migrate` is the same as `jig db migrate`.
- A repeated scalar option or flag keeps its last value; list options
  accumulate. A flag's value must be attached (`--release=false`).
- Asking for help wins even when other arguments are wrong or missing.
  `jig --help <module...> [recipe]` and `jig --list <module>` are accepted.
- A `[default]` recipe run by a bare `jig` or bare module takes no
  arguments; name the recipe to pass any.
- Unknown recipes, options and enum values produce did-you-mean suggestions.
- When required arguments are missing and both stdin and stderr are
  terminals (and `CI` is unset), jig asks for them one by one, then prints
  the equivalent full command. Otherwise it is a usage error. Cancelling a
  prompt or the picker exits with code 130.
- Completion scripts call back into jig (`jig --complete ...`, a hidden
  option) on every completion, so they always reflect the current jigfile.
  The callback prints nothing but candidates, even for a broken jigfile.
- jig's own output goes to stderr; a recipe's stdout is left untouched.
  Exception: help, `--list`, `--dump`, `--show` and `--completions` print to
  stdout.
- Exit codes: the failing script's code; 2 for usage errors; 1 for jigfile
  errors, a missing jigfile and errors raised before a script runs.
- Colour uses only the 16 ANSI colours and text attributes so it follows the
  terminal theme.
- `--lsp` speaks the Language Server Protocol on stdin and stdout and needs
  no jigfile of its own. Each document an editor opens is checked under the
  nearest root jigfile above it that reaches it through `mod` or `import`
  (else as a root itself), with the open documents read in place of the
  disk's, and what loading finds is published per file: on open, on each
  change (full-text sync) and on save. Loading evaluates only constants, so
  no recipe and no backtick runs. Positions are UTF-8 when the editor offers
  it, else UTF-16. Diagnostics are all it serves.

## 3. Architecture

```
crates/
  jig-model    Shared data types. No I/O. The contract between the others.
  jig-syntax   Source text -> ast::File + diagnostics.
  jig-engine   Load modules, check, lower to Schema, evaluate, run.
  jig-cli      Schema -> argument parser, help, lists, diagnostics rendering.
  jig-server   Web UI and JSON API.
  jig          The binary; wires the crates together.
```

Dependency direction: every crate depends on `jig-model`; `jig-engine` also
on `jig-syntax`; `jig-cli` and `jig-server` depend on neither engine nor
syntax (they see only `Schema`, `Invocation`, `Diagnostic` and `RunEvent`);
`jig` depends on all of them.

Flow of one CLI invocation:

1. `jig-cli` pre-scans argv for `--file` and `--color`.
2. `jig-engine` finds and loads the jigfile into a `Project` (parse, resolve
   modules, check, build the `Schema`).
3. `jig-cli` builds the full parser from the `Schema` and turns argv into an
   action: run an `Invocation`, print help, list, and so on.
4. `jig-engine` runs the `Invocation`, reporting through an `EventSink`.

Contracts (fixed; change only via the project lead):

```rust
// jig-syntax
pub fn parse(file: FileId, source: &str) -> Parsed;
pub struct Parsed { pub file: ast::File, pub diagnostics: Vec<Diagnostic> }

// jig-engine
pub fn find_jigfile(start: &Path) -> Option<PathBuf>;
pub struct Project { /* private */ }
pub struct LoadError { pub sources: SourceMap, pub diagnostics: Vec<Diagnostic> }
impl Project {
    pub fn load(jigfile: &Path) -> Result<Project, LoadError>;
    pub fn schema(&self) -> &Schema;
    pub fn sources(&self) -> &SourceMap;
    pub fn warnings(&self) -> &[Diagnostic];
    pub fn choices(&self, recipe: &[String], param: &str, opts: &RunOptions) -> Result<Vec<String>, String>;
    /// Problems with the supplied values only; evaluates no defaults.
    pub fn check_arguments(&self, invocation: &Invocation, opts: &RunOptions) -> Vec<ArgumentError>;
    pub fn recipe_source(&self, recipe: &[String]) -> Option<String>;
    pub fn run(&self, invocation: &Invocation, opts: &RunOptions, sink: &mut dyn EventSink) -> StepStatus;
}
pub struct RunOptions {
    pub invocation_dir: PathBuf,
    pub stdio: StdioMode,      // Inherit (CLI) or Capture (emit RunEvent::Output)
    pub dry_run: bool,
    pub cancel: CancelToken,
}
```

`Project::run` emits `RunEvent::RunFinished` as its last event in every case
and returns the same status.

## 4. Conventions

- Rust 2024, `cargo clippy --all-targets` clean, `cargo fmt` (max width per
  `rustfmt.toml`).
- No `unwrap`/`expect` on anything derived from user input. User-facing
  errors are `Diagnostic`s with spans where a span exists.
- Diagnostic messages: lower-case first letter, no trailing full stop,
  identifiers in backticks, and a `help` when a fix can be suggested.
- Tests live beside the code (`#[cfg(test)]`) or in the crate's `tests/`.

## 5. Trust and known limits

A jigfile is code, trusted like a Makefile or a shell script in the same
repository. Argument values are not: whatever reaches a recipe from the
command line, a prompt, the web form or the API is treated as data (1.7).

- **Loading can run commands.** Backticks used by a variable, a default or a
  `choices(...)` type are evaluated when they are needed, and that includes
  shell completion, `--help` for a recipe with computed choices, the web
  form and `--dry-run`. Do not complete or dry-run in a directory whose
  jigfile you would not run.
- **Secrets.** A `secret` is never printed, interpolated or sent to the
  browser, but one given as `--token VALUE` is in jig's own argument list,
  visible to other processes of the same machine. Prefer an environment
  default (`= env("TOKEN")`) or the prompt.
- **Signals.** When jig is not the leader of its process group, SIGTERM
  stops the script's shell but not processes the script started itself.
- **Web UI.** Anyone who has the URL with its token can run every recipe
  with any argument, as the user who started `jig --ui`. It listens on
  127.0.0.1 only.
- **Display.** Control characters in jigfile text and values are replaced
  before printing. Unicode bidirectional overrides are not.
- **Expressions.** A flat chain of more than 128 operands (`a + b + ...`) is
  rejected.
- **Platforms.** Developed and tested on Linux with bash and zsh. The fish
  completion script, macOS and Windows are untested.
