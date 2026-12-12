//! Usage errors: structured detail plus a rendered, styled message.

use crate::RunFlags;
use crate::help;
use crate::style::{Context, Role};
use crate::text::{self, Layout, Rich, Row, Tok};
use jig_model::Invocation;
use std::fmt;

/// What went wrong, for callers that want to react rather than just print.
#[derive(Clone, Debug, PartialEq)]
pub enum CliErrorKind {
    /// Required parameters were not supplied. Everything else parsed, so an
    /// interactive layer can prompt for `missing` and then run `invocation`.
    MissingArguments {
        /// Canonical path of the recipe (aliases resolved).
        recipe: Vec<String>,
        /// The arguments that were supplied.
        invocation: Invocation,
        /// Names of the missing parameters, in declaration order.
        missing: Vec<String>,
        /// The global run flags that were given.
        flags: RunFlags,
    },
    /// No recipe or module of that name in `module`.
    UnknownRecipe { module: Vec<String>, name: String, suggestions: Vec<String> },
    /// An option that neither jig (`recipe` is `None`) nor the recipe defines.
    UnknownOption { recipe: Option<Vec<String>>, option: String, suggestion: Option<String> },
    /// A positional argument the recipe has no parameter for.
    UnexpectedArgument { recipe: Vec<String>, argument: String },
    /// A value that does not fit its parameter's type. `recipe` is `None`
    /// for one of jig's own options.
    InvalidValue {
        recipe: Option<Vec<String>>,
        param: String,
        value: String,
        reason: String,
        suggestion: Option<String>,
    },
    /// An option that needs a value was given none.
    MissingValue { recipe: Option<Vec<String>>, param: String },
    /// The request needs a jigfile and none is loaded. The binary decides
    /// whether to print this or its own load diagnostics.
    NoJigfile,
    /// Any other misuse of the command line.
    Usage,
}

/// A command-line error, ready to print to stderr.
#[derive(Clone, Debug)]
pub struct CliError {
    // Boxed so that `Result<Action, CliError>` stays small.
    inner: Box<Inner>,
}

#[derive(Clone, Debug)]
struct Inner {
    kind: CliErrorKind,
    message: String,
    rendered: String,
}

impl CliError {
    pub fn kind(&self) -> &CliErrorKind {
        &self.inner.kind
    }

    /// The headline without styling or the `error:` prefix.
    pub fn message(&self) -> &str {
        &self.inner.message
    }

    /// The full message, styled for stderr, ending in a newline.
    pub fn rendered(&self) -> &str {
        &self.inner.rendered
    }

    /// 2 for usage errors; 1 when the problem is the missing jigfile.
    pub fn exit_code(&self) -> i32 {
        match self.inner.kind {
            CliErrorKind::NoJigfile => 1,
            _ => 2,
        }
    }
}

/// A one-line `error: message` for stderr in jig's style, for failures that
/// are neither usage errors nor diagnostics (an unreadable file, say).
/// `` `code` `` in the message is emphasised.
pub fn render_error(message: &str, ctx: &Context) -> String {
    render_labelled(Role::Error, "error:", message, ctx)
}

/// Like [`render_error`], with a `warning:` label.
pub fn render_warning(message: &str, ctx: &Context) -> String {
    render_labelled(Role::Warning, "warning:", message, ctx)
}

fn render_labelled(role: Role, label: &str, message: &str, ctx: &Context) -> String {
    let mut out = String::new();
    // A message may run over several lines; the label goes on the first.
    for (i, text) in message.trim_end_matches('\n').split('\n').enumerate() {
        let mut line = if i == 0 { Rich::of(role, label).with(Role::Plain, " ") } else { Rich::new() };
        line.append(markup(text.trim_end_matches('\r'), Role::Bold));
        line.render_into(&mut out, ctx.err);
        out.push('\n');
    }
    out
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.inner.rendered)
    }
}

impl std::error::Error for CliError {}

/// Text with `` `code` `` segments, the code styled with `role`.
pub(crate) fn markup(text: &str, role: Role) -> Rich {
    let mut rich = Rich::new();
    for (i, part) in text.split('`').enumerate() {
        if i % 2 == 1 {
            rich.push(Role::Plain, "`");
            rich.push(role, part);
            rich.push(Role::Plain, "`");
        } else {
            rich.push(Role::Plain, part);
        }
    }
    rich
}

/// A headline: only the first `` `code` `` segment, the offending text, is
/// highlighted.
pub(crate) fn offending(text: &str) -> Rich {
    let mut rich = Rich::new();
    for (i, part) in text.split('`').enumerate() {
        if i % 2 == 1 {
            rich.push(Role::Plain, "`");
            rich.push(if i == 1 { Role::Invalid } else { Role::Plain }, part);
            rich.push(Role::Plain, "`");
        } else {
            rich.push(Role::Plain, part);
        }
    }
    rich
}

/// Break styled text into wrappable words, keeping `` `code spans` `` whole.
fn words(rich: &Rich) -> Vec<Tok> {
    text::words(rich)
}

/// Assembles the parts of a usage error in cargo's order: headline, detail
/// rows, tips, usage, pointer to help.
pub(crate) struct ErrorBuilder {
    kind: CliErrorKind,
    headline: Rich,
    rows: Vec<Row>,
    tips: Vec<Rich>,
    usage: Vec<Vec<Tok>>,
    help_command: Option<String>,
}

impl ErrorBuilder {
    pub fn new(kind: CliErrorKind, headline: Rich) -> ErrorBuilder {
        ErrorBuilder { kind, headline, rows: Vec::new(), tips: Vec::new(), usage: Vec::new(), help_command: None }
    }

    /// Detail lines listed under the headline.
    pub fn rows(mut self, rows: Vec<Row>) -> ErrorBuilder {
        self.rows = rows;
        self
    }

    pub fn tip(mut self, tip: Rich) -> ErrorBuilder {
        self.tips.push(tip);
        self
    }

    pub fn tip_if(self, tip: Option<Rich>) -> ErrorBuilder {
        match tip {
            Some(tip) => self.tip(tip),
            None => self,
        }
    }

    /// The `Usage:` block and the command whose `--help` to point at.
    pub fn usage(mut self, variants: Vec<Vec<Tok>>, help_command: String) -> ErrorBuilder {
        self.usage = variants;
        self.help_command = Some(help_command);
        self
    }

    pub fn build(self, ctx: &Context) -> CliError {
        let st = ctx.err;
        let mut out = String::new();

        const LABEL: &str = "error:";
        let lead = LABEL.len() + 1;
        let avail = ctx.width.saturating_sub(lead).max(16);
        for (i, line) in text::wrap(&words(&self.headline), avail, avail).iter().enumerate() {
            if i == 0 {
                st.paint_into(&mut out, Role::Error, LABEL);
                out.push(' ');
            } else {
                text::pad(&mut out, lead);
            }
            line.render_into(&mut out, st);
            out.push('\n');
        }
        if !self.rows.is_empty() {
            Layout::fit(&self.rows, 2, ctx.width).push_rows(&mut out, &self.rows, st);
        }

        if !self.tips.is_empty() {
            out.push('\n');
            const TIP: &str = "tip:";
            let lead = 2 + TIP.len() + 1;
            let avail = ctx.width.saturating_sub(lead).max(16);
            for tip in &self.tips {
                for (i, line) in text::wrap(&words(tip), avail, avail).iter().enumerate() {
                    if i == 0 {
                        text::pad(&mut out, 2);
                        st.paint_into(&mut out, Role::Tip, TIP);
                        out.push(' ');
                    } else {
                        text::pad(&mut out, lead);
                    }
                    line.render_into(&mut out, st);
                    out.push('\n');
                }
            }
        }

        if !self.usage.is_empty() {
            out.push('\n');
            help::push_usage(&mut out, &self.usage, ctx.width, st);
        }
        if let Some(command) = &self.help_command {
            out.push('\n');
            let mut toks = text::prose("For more information, try", Role::Plain);
            toks.push(Tok::Unit(
                Rich::plain("`").with(Role::Literal, format!("{command} --help")).with(Role::Plain, "`."),
            ));
            text::push_wrapped(&mut out, &toks, 0, ctx.width, st);
        }

        let message = self.headline.render(crate::Styling::plain());
        CliError { inner: Box::new(Inner { kind: self.kind, message, rendered: out }) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Styling;

    #[test]
    fn markup_styles_code_segments() {
        let rich = markup("unknown recipe `biuld` in `db`", Role::Invalid);
        assert_eq!(rich.render(Styling::plain()), "unknown recipe `biuld` in `db`");
        assert_eq!(rich.render(Styling::colored()), "unknown recipe `\x1b[1;33mbiuld\x1b[0m` in `\x1b[1;33mdb\x1b[0m`");
    }

    #[test]
    fn one_line_messages() {
        assert_eq!(
            render_error("cannot read `jigfile`: permission denied", &Context::plain(80)),
            "error: cannot read `jigfile`: permission denied\n"
        );
        assert_eq!(
            render_warning("`jigfile` already exists", &Context::colored(80)),
            "\x1b[1;33mwarning:\x1b[0m `\x1b[1mjigfile\x1b[0m` already exists\n"
        );
    }

    #[test]
    fn one_line_messages_keep_their_line_breaks_and_nothing_else() {
        let ctx = Context::plain(80);
        assert_eq!(render_error("cannot run `x`:\nfirst\r\nsecond\n", &ctx), "error: cannot run `x`:\nfirst\nsecond\n");
        assert_eq!(render_error("bad \x1b[2J name\x07", &ctx), "error: bad \u{fffd}[2J name\u{fffd}\n");
    }

    #[test]
    fn headlines_highlight_only_the_offending_text() {
        let rich = offending("unknown option `--frce` for recipe `push`");
        assert_eq!(rich.render(Styling::colored()), "unknown option `\x1b[1;33m--frce\x1b[0m` for recipe `push`");
    }

    #[test]
    fn layout_of_a_full_error() {
        let ctx = Context::plain(60);
        let err = ErrorBuilder::new(CliErrorKind::Usage, offending("unknown option `--frce`"))
            .tip(markup("a similar option exists: `--force`", Role::Valid))
            .usage(
                vec![vec![Tok::word(Role::Literal, "jig push"), Tok::word(Role::Placeholder, "[OPTIONS]")]],
                "jig push".into(),
            )
            .build(&ctx);
        assert_eq!(
            err.rendered(),
            "error: unknown option `--frce`\n\n  tip: a similar option exists: `--force`\n\nUsage: jig push [OPTIONS]\n\nFor more information, try `jig push --help`.\n"
        );
        assert_eq!(err.message(), "unknown option `--frce`");
        assert_eq!(err.exit_code(), 2);
        assert_eq!(err.to_string(), err.rendered());
    }

    #[test]
    fn long_headlines_and_tips_wrap_under_their_text() {
        let ctx = Context::plain(40);
        let err =
            ErrorBuilder::new(CliErrorKind::Usage, Rich::plain("this headline is long enough that it has to wrap"))
                .tip(Rich::plain("and this tip is also long enough that it wraps too"))
                .build(&ctx);
        assert_eq!(
            err.rendered(),
            "error: this headline is long enough that\n       it has to wrap\n\n  tip: and this tip is also long enough\n       that it wraps too\n"
        );
    }
}
