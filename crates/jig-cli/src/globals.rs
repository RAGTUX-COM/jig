//! jig's own options: one table drives the parser, the pre-scan, the help
//! and the suggestions.

/// One global option.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GlobalOpt {
    pub long: &'static str,
    pub short: Option<char>,
    /// Placeholder of the value it takes, if any.
    pub value: Option<&'static str>,
    pub help: &'static str,
    /// Extra sentences shown by `--help` only.
    pub more: &'static str,
    /// Dimmed `[...]` annotations.
    pub notes: &'static [&'static str],
    /// A built-in command (does something instead of running a recipe)
    /// rather than a modifier.
    pub command: bool,
}

const fn opt(long: &'static str, short: Option<char>, value: Option<&'static str>, help: &'static str) -> GlobalOpt {
    GlobalOpt { long, short, value, help, more: "", notes: &[], command: false }
}

const fn cmd(long: &'static str, short: Option<char>, value: Option<&'static str>, help: &'static str) -> GlobalOpt {
    GlobalOpt { long, short, value, help, more: "", notes: &[], command: true }
}

pub(crate) const FILE: &str = "file";
pub(crate) const DRY_RUN: &str = "dry-run";
pub(crate) const TRACE: &str = "trace";
pub(crate) const QUIET: &str = "quiet";
pub(crate) const YES: &str = "yes";
pub(crate) const COLOR: &str = "color";
pub(crate) const LIST: &str = "list";
pub(crate) const CHOOSE: &str = "choose";
pub(crate) const SHOW: &str = "show";
pub(crate) const DUMP: &str = "dump";
pub(crate) const UI: &str = "ui";
pub(crate) const PORT: &str = "port";
pub(crate) const NO_OPEN: &str = "no-open";
pub(crate) const LSP: &str = "lsp";
pub(crate) const COMPLETIONS: &str = "completions";
pub(crate) const INIT: &str = "init";
pub(crate) const HELP: &str = "help";
pub(crate) const VERSION: &str = "version";

/// In the order they are listed in help.
pub(crate) const GLOBALS: &[GlobalOpt] = &[
    GlobalOpt {
        more: "By default jig looks for `jigfile`, `Jigfile` or `.jigfile` in the working directory and then in each \
               parent directory.",
        ..opt(FILE, Some('f'), Some("PATH"), "Use this jigfile")
    },
    GlobalOpt {
        more: "Dependencies are included. Backtick commands in variables and defaults do run, because the scripts \
               are built from their output.",
        ..opt(DRY_RUN, Some('n'), None, "Print each script instead of running it (backticks are still evaluated)")
    },
    opt(TRACE, Some('x'), None, "Print each script before running it"),
    GlobalOpt {
        more: "Errors and the recipes' own output are still shown.",
        ..opt(QUIET, Some('q'), None, "Suppress jig's own output")
    },
    GlobalOpt {
        more: "Needed to run a recipe marked `[confirm]` when stdin is not a terminal.",
        ..opt(YES, Some('y'), None, "Answer yes to confirmation prompts")
    },
    GlobalOpt {
        more: "`auto` colours a stream only when it is a terminal, and honours `NO_COLOR`, `CLICOLOR_FORCE` and \
               `TERM=dumb`.",
        notes: &["[default: auto]", "[possible values: auto, always, never]"],
        ..opt(COLOR, None, Some("WHEN"), "Colour jig's output")
    },
    GlobalOpt {
        more: "Follow it with a module name to list only that module.",
        ..cmd(LIST, Some('l'), None, "List every recipe, including those in modules")
    },
    GlobalOpt {
        more: "Type to narrow the list, move with the arrow keys, Enter runs the recipe and asks for any required \
               arguments.",
        ..cmd(CHOOSE, None, None, "Pick a recipe to run from a filterable list")
    },
    GlobalOpt {
        more: "Name a recipe in a module as `db::migrate` or `db migrate`.",
        ..cmd(SHOW, None, Some("RECIPE"), "Print a recipe's source")
    },
    cmd(DUMP, None, None, "Print the schema of all recipes as JSON"),
    cmd(UI, None, None, "Serve the web UI"),
    GlobalOpt { notes: &["[with --ui]"], ..cmd(PORT, None, Some("PORT"), "Port for the web UI") },
    GlobalOpt { notes: &["[with --ui]"], ..cmd(NO_OPEN, None, None, "Do not open the web UI in a browser") },
    GlobalOpt {
        more: "jig's own errors and warnings on each jigfile the editor opens, as it is typed, over the Language \
               Server Protocol on stdin and stdout. No recipe and no backtick runs.",
        ..cmd(LSP, None, None, "Serve jigfile diagnostics to an editor")
    },
    GlobalOpt {
        more: "Load it with `source <(jig --completions bash)`, likewise for zsh, or `jig --completions fish | source`.",
        notes: &["[possible values: bash, zsh, fish]"],
        ..cmd(COMPLETIONS, None, Some("SHELL"), "Print a shell completion script")
    },
    cmd(INIT, None, None, "Write a starter jigfile"),
    cmd(HELP, Some('h'), None, "Print help (see more with `--help`)"),
    cmd(VERSION, Some('V'), None, "Print version"),
];

pub(crate) fn by_long(long: &str) -> Option<&'static GlobalOpt> {
    GLOBALS.iter().find(|g| g.long == long)
}

pub(crate) fn by_short(short: char) -> Option<&'static GlobalOpt> {
    GLOBALS.iter().find(|g| g.short == Some(short))
}

/// Look up `--long` or `-s` as typed (an attached `=value` is ignored).
pub(crate) fn by_flag(flag: &str) -> Option<&'static GlobalOpt> {
    if let Some(long) = flag.strip_prefix("--") {
        by_long(long.split('=').next().unwrap_or(long))
    } else {
        let mut chars = flag.strip_prefix('-')?.chars();
        let short = chars.next()?;
        by_short(short)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_consistent() {
        for (i, g) in GLOBALS.iter().enumerate() {
            assert!(!GLOBALS[..i].iter().any(|o| o.long == g.long), "duplicate --{}", g.long);
            if let Some(s) = g.short {
                assert!(!GLOBALS[..i].iter().any(|o| o.short == Some(s)), "duplicate -{s}");
            }
            assert!(!g.help.ends_with('.'), "--{}: help has no trailing full stop", g.long);
        }
    }

    #[test]
    fn lookup() {
        assert_eq!(by_flag("--dry-run").map(|g| g.long), Some(DRY_RUN));
        assert_eq!(by_flag("--color=always").map(|g| g.long), Some(COLOR));
        assert_eq!(by_flag("-n").map(|g| g.long), Some(DRY_RUN));
        assert_eq!(by_flag("-V").map(|g| g.long), Some(VERSION));
        assert!(by_flag("--release").is_none());
        assert!(by_flag("build").is_none());
        assert!(by_flag("-").is_none());
    }
}
