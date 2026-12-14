# jig

```
   _ _
  (_|_) __ _
  | | |/ _` |
  | | | (_| |
 _/ |_|\__, |
|__/   |___/
```

**Documentation: <https://jig.ragtux.com>**

**Discord: <https://discord.gg/TeaYB7ArbJ>**

A command runner in the spirit of [`just`](https://github.com/casey/just),
with typed parameters. Each recipe declares its arguments once, and jig
turns that into real command-line flags, per-recipe help, shell completion,
interactive prompts and a web form.

```jig
# Deploy a release to an environment
[confirm("Deploy {{version}} to {{env}}?")]
[example("jig deploy prod --replicas 4 --dry-run")]
deploy(
    env: "dev" | "staging" | "prod",          # Target environment
    --replicas -r: int(1..16) = 2,            # Instances to run
    --tag -t: [string] = [],                  # Extra image tags (repeatable)
    --dry-run,                                # Print the plan, change nothing
): (build --release) test
    ./scripts/deploy "$env" {{--replicas}} {{--tag}} {{--dry-run}}
```

```console
$ jig deploy -h
Deploy a release to an environment

Usage: jig deploy [OPTIONS] <ENV>

Arguments:
  <ENV>                 Target environment [possible values: dev, staging, prod]

Options:
  -r, --replicas <INT>  Instances to run [default: 2] [range: 1..16]
  -t, --tag <STRING>    Extra image tags (repeatable) [repeatable]
      --dry-run         Print the plan, change nothing
  -h, --help            Print help (see more with `--help`)

$ jig deploy prod --replicas 99
error: invalid value for `--replicas <INT>`: 99 is not between 1 and 16

Usage: jig deploy [OPTIONS] <ENV>

For more information, try `jig deploy --help`.
```

## Build

```console
$ cargo build --release
$ ./target/release/jig --version
```

Requires a recent stable Rust. Developed and tested on Linux.

## Quick start

```console
$ jig --init            # write a starter jigfile
$ jig                   # list recipes (or run the [default] one)
$ jig hello --help      # arguments and options of one recipe
$ jig hello jig --shout
```

Try the larger example in `examples/demo/`:

```console
$ cd examples/demo
$ jig --list
$ jig db migrate --env staging --dry-run
$ jig deploy            # asks for the missing argument on a terminal
$ jig --choose          # pick a recipe from a filtered list
$ jig --ui              # the same recipes as web forms
```

## The jigfile

A project has a `jigfile` at its root; `mod db` loads `db.jig` and makes its
recipes available as `jig db <recipe>`.

- **Parameters** are written the way they are typed: a bare name is a
  positional, `--name` is an option, `--name -n` adds a short form.
- **Types**: `string`, `int(1..16)`, `float(0.0..1.0)`, `bool`,
  `path(file)`, `secret`, `"a" | "b"`, ``choices(`command`)`` and `[T]`
  lists. With no default a parameter is required.
- **The body is one script**, run with `sh -eu -c` (or `set shell := [...]`,
  or any interpreter via a `#!` first line). `cd` and multi-line `if` work
  as they do in a shell.
- **Using parameters**: every parameter is an environment variable
  (`--dry-run` is `$dry_run`). `{{name}}` inserts a value as data. jig
  never pastes the value into the script: it passes it in an environment
  variable and writes a reference (`"${__jig_name}"`), so `'$(rm -rf ~)'`
  given as an argument is printed, not run. `--dry-run` shows the script
  with the values listed under it. `{{name}}` works in POSIX shells; for
  fish, Python and other interpreters read the environment variable.
  `{{{name}}}` inserts verbatim. `{{--name}}` forwards an option as it was
  declared: `--replicas 4`, `--dry-run`, or nothing when unset.
- **Dependencies** run first and take arguments in command-line shape:
  `deploy: (build --release) test`.
- **Attributes**: `[group("deploy")]`, `[default]`, `[private]`,
  `[confirm("...")]`, `[example("...")]`, `[no-cd]`.

The full language reference is at <https://jig.ragtux.com/jigfile> and in
[`docs/DESIGN.md`](docs/DESIGN.md).

## Command line

Recipes own the bare namespace; jig's own commands are options that go
before the recipe name.

| Option | Meaning |
|---|---|
| `-l, --list` | List every recipe, grouped |
| `-h` / `--help` | Short / long help for jig, a module or a recipe |
| `-n, --dry-run` | Print the scripts instead of running them |
| `-x, --trace` | Print each script before running it |
| `-q, --quiet` | Suppress jig's own output |
| `-y, --yes` | Answer yes to `[confirm]` |
| `-f, --file <PATH>` | Use this jigfile |
| `--choose` | Pick a recipe interactively |
| `--show <RECIPE>` | Print a recipe's source |
| `--dump` | Print the schema of all recipes as JSON |
| `--ui` | Serve the web UI (`--port`, `--no-open`) |
| `--lsp` | Serve jigfile diagnostics to an editor |
| `--completions <SHELL>` | Print a completion script for bash, zsh or fish |

Colour is on when the output is a terminal and follows the terminal's
theme; `--color`, `NO_COLOR` and `CLICOLOR_FORCE` are honoured.

### Shell completion

```console
$ source <(jig --completions bash)        # bash
$ source <(jig --completions zsh)         # zsh
$ jig --completions fish | source         # fish
```

Completion asks jig on every key press, so recipes, options and values
always match the jigfile in the current directory.

## Web UI

`jig --ui` serves a page on `127.0.0.1` with a form for every recipe:
toggles for flags, dropdowns for enums, number inputs with ranges. It shows
the equivalent `jig` command as you fill the form in, streams the output,
and reloads when the jigfile changes.

The server runs commands, so it binds to localhost only, requires a
per-process token (carried in the printed URL), and rejects requests from
other origins.

## Editors

`jig --lsp` is a language server for jigfiles: as you type, the editor
shows the errors and warnings jig itself would report, in the jigfile and
in its modules, with the unsaved text checked. It runs no recipe and no
backtick. It reports diagnostics and nothing else; point an editor's LSP
client at `jig --lsp` for files named `jigfile`, `Jigfile`, `.jigfile` and
`*.jig`.

Neovim (0.11 or later), in `init.lua`:

```lua
vim.filetype.add({
  extension = { jig = "jig" },
  filename = { jigfile = "jig", Jigfile = "jig", [".jigfile"] = "jig" },
})
vim.lsp.config("jig", { cmd = { "jig", "--lsp" }, filetypes = { "jig" } })
vim.lsp.enable("jig")
```

Helix, in `~/.config/helix/languages.toml`:

```toml
[language-server.jig]
command = "jig"
args = ["--lsp"]

[[language]]
name = "jig"
scope = "source.jig"
file-types = ["jig", { glob = "jigfile" }, { glob = "Jigfile" }, { glob = ".jigfile" }]
comment-token = "#"
language-servers = ["jig"]
```

[`editors/tree-sitter-jig`](editors/tree-sitter-jig) is a tree-sitter
grammar with a highlight query, for syntax highlighting.

## Trust

A jigfile is code and is trusted like a Makefile; argument values are data
and are never executed. Two things follow from the first half: shell
completion and `--dry-run` evaluate the jigfile's backticks, so do not use
them in a directory whose jigfile you would not run; and a value passed on
to something that evaluates its input (`eval`, `ssh host "..."`, shell
arithmetic) needs its own validation or an `int` type. Details and known limits are in
[`docs/DESIGN.md`](docs/DESIGN.md), sections 1.7 and 5.

## Layout

```
crates/
  jig-model    Shared data types (syntax tree, schema, values, events)
  jig-syntax   Parser
  jig-engine   Loading, checking, evaluation, execution
  jig-cli      Argument parsing, help, diagnostics, prompts, completion
  jig-server   Web UI and JSON API
  jig          The binary
editors/
  tree-sitter-jig  The grammar for editors (not part of the workspace)
```

Run the tests with `cargo test --workspace`.

## Licence

MIT, see [LICENSE](LICENSE).
