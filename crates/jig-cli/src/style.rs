//! The palette: every colour jig prints is decided here.
//!
//! Only the 16 ANSI colours and the bold / dim / underline attributes are
//! used, so output follows the terminal's theme. Text is styled by *role*
//! (heading, literal, placeholder...) rather than by colour, which keeps help,
//! errors, diagnostics and run output visually consistent.

use std::io::IsTerminal;
use std::path::PathBuf;
use std::str::FromStr;

/// The value of `--color`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ColorChoice {
    /// Colour when the stream is a terminal, honouring `NO_COLOR`,
    /// `CLICOLOR_FORCE`, `CLICOLOR` and `TERM=dumb`.
    #[default]
    Auto,
    Always,
    Never,
}

impl ColorChoice {
    pub const VALUES: [&'static str; 3] = ["auto", "always", "never"];
}

impl FromStr for ColorChoice {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, ()> {
        match s {
            "auto" => Ok(ColorChoice::Auto),
            "always" => Ok(ColorChoice::Always),
            "never" => Ok(ColorChoice::Never),
            _ => Err(()),
        }
    }
}

/// What a piece of text is. The palette maps each role to SGR attributes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Unstyled text.
    Plain,
    /// Section headings: `Usage:`, `Options:`, a recipe group.
    Heading,
    /// Things the user types verbatim: recipe names, flags, commands.
    Literal,
    /// Things the user replaces: `<ENV>`, `[OPTIONS]`.
    Placeholder,
    /// Secondary information: `[default: 2]`, example descriptions, scripts.
    Dim,
    /// The `error:` label and primary diagnostic underlines.
    Error,
    /// The `warning:` label and its underlines.
    Warning,
    /// The `tip:` / `help:` labels.
    Tip,
    /// The offending word in a usage error.
    Invalid,
    /// A suggested replacement.
    Valid,
    /// Emphasis without colour: messages, the `note:` label, step names.
    Bold,
    /// Diagnostic gutters, line numbers and secondary underlines.
    Gutter,
    /// The marker in front of a step header.
    Marker,
    /// The characters of a list entry that match what was typed.
    Match,
}

impl Role {
    /// SGR parameters for this role. Restricted to bold (1), dim (2),
    /// underline (4) and the standard foreground colours (30-37).
    const fn sgr(self) -> &'static str {
        match self {
            Role::Plain => "",
            Role::Heading => "1;32",
            Role::Literal => "1;36",
            Role::Placeholder => "36",
            Role::Dim => "2",
            Role::Error => "1;31",
            Role::Warning => "1;33",
            Role::Tip => "1;32",
            Role::Invalid => "1;33",
            Role::Valid => "1;32",
            Role::Bold => "1",
            Role::Gutter => "1;34",
            Role::Marker => "1;36",
            Role::Match => "1;4",
        }
    }
}

/// Whether one output stream gets colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Styling {
    color: bool,
}

impl Styling {
    /// No escape sequences at all.
    pub const fn plain() -> Styling {
        Styling { color: false }
    }

    pub const fn colored() -> Styling {
        Styling { color: true }
    }

    pub const fn new(color: bool) -> Styling {
        Styling { color }
    }

    pub const fn is_colored(self) -> bool {
        self.color
    }

    /// Resolve `--color` for one stream. `is_terminal` is whether that
    /// specific stream is a terminal; `env` looks up environment variables.
    pub fn resolve(choice: ColorChoice, is_terminal: bool, env: impl Fn(&str) -> Option<String>) -> Styling {
        let set = |name: &str| env(name).filter(|v| !v.is_empty());
        let color = match choice {
            ColorChoice::Always => true,
            ColorChoice::Never => false,
            ColorChoice::Auto => {
                if set("NO_COLOR").is_some() {
                    false
                } else if set("CLICOLOR_FORCE").is_some_and(|v| v != "0") {
                    true
                } else if set("CLICOLOR").is_some_and(|v| v == "0") || set("TERM").is_some_and(|v| v == "dumb") {
                    false
                } else {
                    is_terminal
                }
            }
        };
        Styling { color }
    }

    /// `text` wrapped in this role's escape sequences, or on its own when
    /// colour is off, the role is plain or the text is empty. Control
    /// characters in `text` are replaced, so that it cannot carry escape
    /// sequences of its own.
    pub fn paint(self, role: Role, text: &str) -> String {
        let mut out = String::with_capacity(text.len() + 12);
        self.paint_into(&mut out, role, text);
        out
    }

    pub(crate) fn paint_into(self, out: &mut String, role: Role, text: &str) {
        let text = crate::text::sanitize(text);
        let text = text.as_ref();
        let sgr = role.sgr();
        if !self.color || sgr.is_empty() || text.is_empty() {
            out.push_str(text);
        } else {
            out.push_str("\x1b[");
            out.push_str(sgr);
            out.push('m');
            out.push_str(text);
            out.push_str("\x1b[0m");
        }
    }
}

/// Everything the renderers need to know about where output is going.
#[derive(Clone, Debug)]
pub struct Context {
    /// Name shown in usage lines; normally `jig`.
    pub program: String,
    /// Printed by `--version`.
    pub version: String,
    /// Styling for stdout: help, lists, version.
    pub out: Styling,
    /// Styling for stderr: errors, diagnostics, run output.
    pub err: Styling,
    /// Columns to wrap to.
    pub width: usize,
    /// Paths under this directory are displayed relative to it.
    pub cwd: Option<PathBuf>,
    /// Whether non-ASCII symbols may be printed.
    pub unicode: bool,
}

/// Widest line jig will produce even on a very wide terminal.
pub const MAX_WIDTH: usize = 100;
/// Width used when the terminal's cannot be determined.
pub const DEFAULT_WIDTH: usize = 80;
const MIN_WIDTH: usize = 30;

impl Context {
    /// Inspect the real environment: whether stdout and stderr are terminals
    /// (decided separately), the colour variables, `COLUMNS`, the terminal
    /// size, the locale and the working directory.
    pub fn from_env(color: ColorChoice) -> Context {
        let env = |name: &str| std::env::var(name).ok();
        Context {
            program: "jig".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            out: Styling::resolve(color, std::io::stdout().is_terminal(), env),
            err: Styling::resolve(color, std::io::stderr().is_terminal(), env),
            width: resolve_width(env("COLUMNS").as_deref(), terminal_size::terminal_size().map(|(w, _)| w.0 as usize)),
            cwd: std::env::current_dir().ok(),
            unicode: locale_is_utf8(env),
        }
    }

    /// A fixed context with no colour, for tests and for piping.
    pub fn plain(width: usize) -> Context {
        Context {
            program: "jig".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            out: Styling::plain(),
            err: Styling::plain(),
            width,
            cwd: None,
            unicode: true,
        }
    }

    /// Like [`Context::plain`] but with colour on both streams.
    pub fn colored(width: usize) -> Context {
        Context { out: Styling::colored(), err: Styling::colored(), ..Context::plain(width) }
    }

    /// `path` as a person in the working directory would write it:
    /// relative when it lies inside, `../` when it is at most a few levels
    /// up, absolute otherwise.
    pub(crate) fn display_path(&self, path: &std::path::Path) -> String {
        /// Furthest up that still reads better than an absolute path.
        const MAX_UP: usize = 3;
        let shown = |path: &std::path::Path| crate::text::sanitize(&path.display().to_string()).into_owned();
        let Some(cwd) = self.cwd.as_deref() else {
            return shown(path);
        };
        if let Ok(inside) = path.strip_prefix(cwd) {
            return if inside.as_os_str().is_empty() { ".".to_string() } else { shown(inside) };
        }
        if path.is_absolute() && cwd.is_absolute() {
            let common = path.components().zip(cwd.components()).take_while(|(a, b)| a == b).count();
            let up = cwd.components().count() - common;
            // Sharing only the root is not being nearby.
            if common > 1 && up <= MAX_UP {
                let mut relative = PathBuf::new();
                relative.extend(std::iter::repeat_n("..", up));
                relative.extend(path.components().skip(common));
                return shown(&relative);
            }
        }
        shown(path)
    }
}

/// `COLUMNS` wins over the detected size; the result is capped at
/// [`MAX_WIDTH`] and falls back to [`DEFAULT_WIDTH`].
pub(crate) fn resolve_width(columns: Option<&str>, terminal: Option<usize>) -> usize {
    let from_env = columns.and_then(|c| c.trim().parse::<usize>().ok()).filter(|w| *w > 0);
    match from_env.or(terminal.filter(|w| *w > 0)) {
        Some(w) => w.clamp(MIN_WIDTH, MAX_WIDTH),
        None => DEFAULT_WIDTH,
    }
}

fn locale_is_utf8(env: impl Fn(&str) -> Option<String>) -> bool {
    if cfg!(windows) {
        return true;
    }
    ["LC_ALL", "LC_CTYPE", "LANG"].iter().find_map(|name| env(name).filter(|v| !v.is_empty())).is_some_and(|v| {
        let v = v.to_ascii_lowercase();
        v.contains("utf-8") || v.contains("utf8")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| vars.iter().find(|(k, _)| *k == name).map(|(_, v)| v.to_string())
    }

    #[test]
    fn auto_follows_the_stream() {
        assert!(Styling::resolve(ColorChoice::Auto, true, env(&[])).is_colored());
        assert!(!Styling::resolve(ColorChoice::Auto, false, env(&[])).is_colored());
    }

    #[test]
    fn auto_honours_environment() {
        let auto = |tty, vars: &[(&str, &str)]| Styling::resolve(ColorChoice::Auto, tty, env(vars)).is_colored();
        assert!(!auto(true, &[("NO_COLOR", "1")]));
        assert!(auto(true, &[("NO_COLOR", "")]), "an empty NO_COLOR does not count");
        assert!(auto(false, &[("CLICOLOR_FORCE", "1")]));
        assert!(!auto(false, &[("CLICOLOR_FORCE", "0")]));
        assert!(!auto(true, &[("NO_COLOR", "1"), ("CLICOLOR_FORCE", "1")]), "NO_COLOR wins");
        assert!(!auto(true, &[("TERM", "dumb")]));
        assert!(!auto(true, &[("CLICOLOR", "0")]));
        assert!(auto(true, &[("TERM", "xterm-256color")]));
    }

    #[test]
    fn explicit_choice_ignores_environment() {
        assert!(Styling::resolve(ColorChoice::Always, false, env(&[("NO_COLOR", "1")])).is_colored());
        assert!(!Styling::resolve(ColorChoice::Never, true, env(&[("CLICOLOR_FORCE", "1")])).is_colored());
    }

    #[test]
    fn paint_wraps_only_when_coloured() {
        assert_eq!(Styling::plain().paint(Role::Error, "error"), "error");
        assert_eq!(Styling::colored().paint(Role::Error, "error"), "\x1b[1;31merror\x1b[0m");
        assert_eq!(Styling::colored().paint(Role::Plain, "text"), "text");
        assert_eq!(Styling::colored().paint(Role::Dim, ""), "");
        // Whatever is painted cannot bring escape sequences of its own.
        assert_eq!(Styling::plain().paint(Role::Plain, "a\x1b[2Jb\x07"), "a\u{fffd}[2Jb\u{fffd}");
        assert_eq!(Styling::colored().paint(Role::Error, "a\x1b[0mb"), "\x1b[1;31ma\u{fffd}[0mb\x1b[0m");
    }

    #[test]
    fn paths_are_shown_as_one_would_type_them() {
        let ctx = Context { cwd: Some(PathBuf::from("/work/demo/src/app")), ..Context::plain(80) };
        let show = |path: &str| ctx.display_path(std::path::Path::new(path));
        assert_eq!(show("/work/demo/src/app/jigfile"), "jigfile");
        assert_eq!(show("/work/demo/src/app/db/mod.jig"), "db/mod.jig");
        assert_eq!(show("/work/demo/src/app"), ".");
        // Up to three levels above: relative.
        assert_eq!(show("/work/demo/src/jigfile"), "../jigfile");
        assert_eq!(show("/work/demo/jigfile"), "../../jigfile");
        assert_eq!(show("/work/demo/db/mod.jig"), "../../db/mod.jig");
        assert_eq!(show("/work/jigfile"), "../../../jigfile");
        assert_eq!(show("/work/demo"), "../..");
        assert_eq!(show("/work/other/a/jigfile"), "../../../other/a/jigfile");
        // Further away, or sharing nothing but the root: absolute.
        assert_eq!(show("/jigfile"), "/jigfile");
        assert_eq!(show("/etc/jig/jigfile"), "/etc/jig/jigfile");
        let deep = Context { cwd: Some(PathBuf::from("/work/demo/a/b/c/d")), ..Context::plain(80) };
        assert_eq!(deep.display_path(std::path::Path::new("/work/demo/jigfile")), "/work/demo/jigfile");
        // Relative paths and an unknown working directory are left alone.
        assert_eq!(show("jigfile"), "jigfile");
        assert_eq!(Context::plain(80).display_path(std::path::Path::new("/work/demo/jigfile")), "/work/demo/jigfile");
    }

    #[test]
    fn width_resolution() {
        assert_eq!(resolve_width(None, None), 80);
        assert_eq!(resolve_width(Some("60"), Some(120)), 60);
        assert_eq!(resolve_width(None, Some(120)), 100);
        assert_eq!(resolve_width(Some("bogus"), Some(72)), 72);
        assert_eq!(resolve_width(Some("0"), None), 80);
        assert_eq!(resolve_width(Some("10"), None), 30);
    }

    #[test]
    fn utf8_locale_detection() {
        if cfg!(windows) {
            return;
        }
        assert!(locale_is_utf8(env(&[("LANG", "en_GB.UTF-8")])));
        assert!(locale_is_utf8(env(&[("LC_ALL", "C.utf8"), ("LANG", "C")])));
        assert!(!locale_is_utf8(env(&[("LANG", "C")])));
        assert!(!locale_is_utf8(env(&[])));
    }

    #[test]
    fn color_choice_parses() {
        assert_eq!("always".parse(), Ok(ColorChoice::Always));
        assert_eq!("never".parse(), Ok(ColorChoice::Never));
        assert_eq!("auto".parse(), Ok(ColorChoice::Auto));
        assert!("yes".parse::<ColorChoice>().is_err());
    }
}
