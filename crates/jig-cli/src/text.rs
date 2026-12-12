//! Styled text, display widths, word wrapping and two-column layout.

use crate::style::{Role, Styling};
use std::borrow::Cow;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// What is shown in place of a control character.
pub(crate) const REPLACEMENT: char = '\u{fffd}';
/// What a tab is shown as.
const TAB: &str = "    ";

/// `text` made safe to print on a terminal.
///
/// Names, docs, examples, values and command-line words come from files and
/// people jig does not control, and a terminal obeys escape sequences
/// wherever they come from. Every C0 and C1 control character (ESC, BEL,
/// CR, line breaks too) is replaced by a visible stand-in; a tab becomes
/// spaces. Text that is legitimately multi-line is split into lines before
/// it gets here.
///
/// [`Rich::push`] and [`Styling::paint`](crate::Styling::paint) apply this
/// to everything they are given, so nothing reaches the terminal without
/// it, and [`width`] measures text as it will be shown.
pub(crate) fn sanitize(text: &str) -> Cow<'_, str> {
    if !text.chars().any(char::is_control) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\t' => out.push_str(TAB),
            c if c.is_control() => out.push(REPLACEMENT),
            c => out.push(c),
        }
    }
    Cow::Owned(out)
}

/// Columns `s` occupies in a terminal once it has been through [`sanitize`].
pub(crate) fn width(s: &str) -> usize {
    UnicodeWidthStr::width(sanitize(s).as_ref())
}

/// Columns one character occupies, likewise.
pub(crate) fn char_width(c: char) -> usize {
    match c {
        '\t' => TAB.len(),
        c if c.is_control() => 1,
        c => UnicodeWidthChar::width(c).unwrap_or(0),
    }
}

/// A run of text made of spans with different roles.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Rich {
    spans: Vec<(Role, String)>,
}

impl Rich {
    pub fn new() -> Rich {
        Rich::default()
    }

    pub fn of(role: Role, text: impl Into<String>) -> Rich {
        Rich::new().with(role, text)
    }

    pub fn plain(text: impl Into<String>) -> Rich {
        Rich::of(Role::Plain, text)
    }

    pub fn with(mut self, role: Role, text: impl Into<String>) -> Rich {
        self.push(role, text);
        self
    }

    /// Add text. It is [`sanitize`]d: nothing with a control character in
    /// it can get into a `Rich`, and so none can be printed through one.
    pub fn push(&mut self, role: Role, text: impl Into<String>) {
        let text = text.into();
        if text.is_empty() {
            return;
        }
        let text = match sanitize(&text) {
            Cow::Borrowed(_) => text,
            Cow::Owned(clean) => clean,
        };
        match self.spans.last_mut() {
            Some((last, s)) if *last == role => s.push_str(&text),
            _ => self.spans.push((role, text)),
        }
    }

    pub fn append(&mut self, other: Rich) {
        for (role, text) in other.spans {
            self.push(role, text);
        }
    }

    pub fn width(&self) -> usize {
        self.spans.iter().map(|(_, s)| width(s)).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    /// Whether any character takes two columns.
    pub fn has_wide_chars(&self) -> bool {
        self.chars().any(|(_, c)| char_width(c) > 1)
    }

    pub fn chars(&self) -> impl Iterator<Item = (Role, char)> + '_ {
        self.spans.iter().flat_map(|(role, text)| text.chars().map(move |c| (*role, c)))
    }

    /// How many times `c` occurs in the text.
    pub fn count_char(&self, c: char) -> usize {
        self.spans.iter().map(|(_, text)| text.matches(c).count()).sum()
    }

    /// Cut to at most `max` columns, keeping the styling of what is left.
    pub fn clip(&self, max: usize) -> Rich {
        let mut out = Rich::new();
        let mut used = 0;
        for (role, text) in &self.spans {
            let mut kept = String::new();
            for c in text.chars() {
                let w = char_width(c);
                if used + w > max {
                    out.push(*role, kept);
                    return out;
                }
                kept.push(c);
                used += w;
            }
            out.push(*role, kept);
        }
        out
    }

    /// Without trailing whitespace.
    pub fn trim_end(mut self) -> Rich {
        while let Some((_, text)) = self.spans.last_mut() {
            let kept = text.trim_end().len();
            text.truncate(kept);
            if !text.is_empty() {
                break;
            }
            self.spans.pop();
        }
        self
    }

    /// The same text in a single role.
    pub fn recolor(self, role: Role) -> Rich {
        Rich::of(role, self.spans.into_iter().map(|(_, text)| text).collect::<String>())
    }

    /// The text split at spaces into units that keep their styling.
    pub fn split_words(&self) -> Vec<Rich> {
        let mut words = Vec::new();
        let mut current = Rich::new();
        for (role, text) in &self.spans {
            let mut parts = text.split(' ');
            if let Some(first) = parts.next() {
                current.push(*role, first);
            }
            for part in parts {
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
                current.push(*role, part);
            }
        }
        if !current.is_empty() {
            words.push(current);
        }
        words
    }

    pub fn render_into(&self, out: &mut String, st: Styling) {
        for (role, text) in &self.spans {
            st.paint_into(out, *role, text);
        }
    }

    pub fn render(&self, st: Styling) -> String {
        let mut out = String::new();
        self.render_into(&mut out, st);
        out
    }
}

/// One unit for the wrapper.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Tok {
    /// Text that is never broken across lines.
    Unit(Rich),
    /// A forced line break.
    Break,
}

impl Tok {
    pub fn word(role: Role, text: impl Into<String>) -> Tok {
        Tok::Unit(Rich::of(role, text))
    }
}

/// Split prose into wrapper tokens.
///
/// Lines of a paragraph are reflowed. A blank line separates paragraphs. A
/// line that is indented or starts a list item (`- `, `* `) keeps its own
/// line, and an indented line is kept verbatim.
pub(crate) fn prose(text: &str, role: Role) -> Vec<Tok> {
    let mut toks = Vec::new();
    let mut at_line_start = true;
    for line in text.trim_matches('\n').lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            if !toks.is_empty() {
                if !at_line_start {
                    toks.push(Tok::Break);
                }
                toks.push(Tok::Break);
                at_line_start = true;
            }
            continue;
        }
        let indented = line.starts_with([' ', '\t']);
        let item = line.starts_with("- ") || line.starts_with("* ");
        if (indented || item) && !at_line_start {
            toks.push(Tok::Break);
        }
        if indented {
            toks.push(Tok::word(role, line.replace('\t', "    ")));
            toks.push(Tok::Break);
            at_line_start = true;
        } else {
            toks.extend(line.split_whitespace().map(|w| Tok::word(role, w)));
            at_line_start = false;
        }
    }
    while toks.last() == Some(&Tok::Break) {
        toks.pop();
    }
    // Collapse runs of more than two breaks (more than one blank line).
    let mut out: Vec<Tok> = Vec::with_capacity(toks.len());
    for tok in toks {
        let n = out.len();
        if tok == Tok::Break && n >= 2 && out[n - 1] == Tok::Break && out[n - 2] == Tok::Break {
            continue;
        }
        out.push(tok);
    }
    group_code_spans(out)
}

/// Join the words of each `` `code span` `` into one unit, so that a line
/// is never broken inside one. A backtick without a partner before the
/// next forced break is left alone.
pub(crate) fn group_code_spans(toks: Vec<Tok>) -> Vec<Tok> {
    let mut out = Vec::with_capacity(toks.len());
    // The units since an opening backtick.
    let mut pending: Vec<Rich> = Vec::new();
    for tok in toks {
        match tok {
            Tok::Unit(unit) => {
                let toggles = unit.count_char('`') % 2 == 1;
                if pending.is_empty() && !toggles {
                    out.push(Tok::Unit(unit));
                    continue;
                }
                pending.push(unit);
                if toggles && pending.len() > 1 {
                    let mut span = Rich::new();
                    for (i, word) in pending.drain(..).enumerate() {
                        if i > 0 {
                            // The space takes the styling it sits inside.
                            let (before, after) = (span.spans.last().map(|s| s.0), word.spans.first().map(|s| s.0));
                            span.push(if before == after { before.unwrap_or(Role::Plain) } else { Role::Plain }, " ");
                        }
                        span.append(word);
                    }
                    out.push(Tok::Unit(span));
                }
            }
            Tok::Break => {
                out.extend(pending.drain(..).map(Tok::Unit));
                out.push(Tok::Break);
            }
        }
    }
    out.extend(pending.drain(..).map(Tok::Unit));
    out
}

/// The words of `text` as wrapper units, with code spans kept whole.
pub(crate) fn words(text: &Rich) -> Vec<Tok> {
    group_code_spans(text.split_words().into_iter().map(Tok::Unit).collect())
}

/// Greedy wrap. The first line may be `first` columns wide, later lines
/// `rest`. A unit is never broken while it fits on a line of its own. One
/// that does not starts a new line and is broken at its spaces (but not
/// inside a code span, unless that alone is too long); a single word wider
/// than the line gets a line of its own and overflows.
pub(crate) fn wrap(toks: &[Tok], first: usize, rest: usize) -> Vec<Rich> {
    struct Wrapper {
        first: usize,
        rest: usize,
        lines: Vec<Rich>,
        line: Rich,
        line_width: usize,
        open: bool,
    }

    impl Wrapper {
        fn end_line(&mut self) {
            self.lines.push(std::mem::take(&mut self.line));
            self.line_width = 0;
            self.open = false;
        }

        fn limit(&self) -> usize {
            if self.lines.is_empty() { self.first } else { self.rest }
        }

        /// Text without spaces that is still too wide. Scripts written
        /// without spaces (CJK) may be broken anywhere; anything else, a
        /// URL say, is better left whole and overflowing.
        fn place_long(&mut self, word: Rich) {
            if !word.has_wide_chars() {
                return self.place(word);
            }
            if self.open {
                // Continue the current line after a space, if a character still fits.
                if self.line_width + 3 > self.limit() {
                    self.end_line();
                } else {
                    self.line.push(Role::Plain, " ");
                    self.line_width += 1;
                }
            }
            for (role, c) in word.chars() {
                let width = char_width(c);
                if self.open && self.line_width + width > self.limit() {
                    self.end_line();
                }
                self.line.push(role, c.to_string());
                self.line_width += width;
                self.open = true;
            }
        }

        fn place(&mut self, unit: Rich) {
            let limit = self.limit();
            let width = unit.width();
            if self.open && self.line_width + 1 + width > limit {
                self.end_line();
            }
            if self.open {
                self.line.push(Role::Plain, " ");
                self.line_width += 1;
            }
            self.line.append(unit);
            self.line_width += width;
            self.open = true;
        }
    }

    let mut wrapper = Wrapper { first, rest, lines: Vec::new(), line: Rich::new(), line_width: 0, open: false };
    for tok in toks {
        match tok {
            Tok::Break => wrapper.end_line(),
            Tok::Unit(unit) if unit.width() > first.min(rest) => {
                let limit = first.min(rest);
                let mut pieces = words(unit);
                // A code span that is still too long is broken after all.
                if pieces.iter().any(|p| matches!(p, Tok::Unit(u) if u.width() > limit && u.count_char(' ') > 0)) {
                    pieces = unit.split_words().into_iter().map(Tok::Unit).collect();
                }
                if pieces.len() > 1 && wrapper.open {
                    wrapper.end_line();
                }
                for piece in pieces {
                    let Tok::Unit(word) = piece else { continue };
                    if word.width() > limit {
                        wrapper.place_long(word);
                    } else {
                        wrapper.place(word);
                    }
                }
            }
            Tok::Unit(unit) => wrapper.place(unit.clone()),
        }
    }
    if wrapper.open {
        wrapper.end_line();
    }
    wrapper.lines
}

/// Append `toks` wrapped to `width`, every line indented by `indent`.
pub(crate) fn push_wrapped(out: &mut String, toks: &[Tok], indent: usize, width: usize, st: Styling) {
    let avail = width.saturating_sub(indent).max(MIN_TEXT);
    for line in wrap(toks, avail, avail) {
        push_line(out, indent, &line, st);
    }
}

fn push_line(out: &mut String, indent: usize, line: &Rich, st: Styling) {
    if !line.is_empty() {
        pad(out, indent);
        line.render_into(out, st);
    }
    out.push('\n');
}

pub(crate) fn pad(out: &mut String, n: usize) {
    out.extend(std::iter::repeat_n(' ', n));
}

/// A heading line such as `Options:`.
pub(crate) fn push_heading(out: &mut String, title: &str, st: Styling) {
    st.paint_into(out, Role::Heading, &format!("{title}:"));
    out.push('\n');
}

/// A row of a two-column listing: a term and its description.
#[derive(Clone, Debug)]
pub(crate) struct Row {
    pub left: Rich,
    pub right: Vec<Tok>,
}

const GAP: usize = 2;
/// Narrowest description column worth having beside the terms.
const MIN_DESC: usize = 24;
/// Narrowest text width the wrapper will work with.
const MIN_TEXT: usize = 16;
/// Description indent, relative to the term, when terms and descriptions are stacked.
const STACKED_INDENT: usize = 6;

/// Where the description column of a listing starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Layout {
    indent: usize,
    width: usize,
    /// Width of the term column; terms wider than this get their
    /// description on the following line. Zero stacks every row.
    col: usize,
}

impl Layout {
    /// Fit the term column to the widest term that still leaves a readable
    /// description column. Rows from several sections can share one layout
    /// so that their descriptions line up.
    pub fn fit<'a>(rows: impl IntoIterator<Item = &'a Row>, indent: usize, width: usize) -> Layout {
        let cap = (width * 2 / 5).clamp(16, 36).min(width.saturating_sub(indent + GAP + MIN_DESC));
        let col = rows.into_iter().map(|r| r.left.width()).filter(|w| *w <= cap).max().unwrap_or(0);
        Layout { indent, width, col }
    }

    fn desc_start(&self) -> usize {
        if self.col == 0 { self.indent + STACKED_INDENT } else { self.indent + self.col + GAP }
    }

    pub fn push_rows(&self, out: &mut String, rows: &[Row], st: Styling) {
        let start = self.desc_start();
        let avail = self.width.saturating_sub(start).max(MIN_TEXT);
        for row in rows {
            pad(out, self.indent);
            row.left.render_into(out, st);
            let lines = wrap(&row.right, avail, avail);
            let mut lines = lines.iter();
            let left_width = row.left.width();
            if self.col != 0 && left_width <= self.col {
                match lines.next() {
                    Some(first) if !first.is_empty() => {
                        pad(out, start - self.indent - left_width);
                        first.render_into(out, st);
                    }
                    _ => {}
                }
            }
            out.push('\n');
            for line in lines {
                push_line(out, start, line, st);
            }
        }
    }
}

/// `text` cut to at most `max` columns, ending in `...` when shortened.
pub(crate) fn truncate(text: &str, max: usize) -> String {
    if width(text) <= max {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = char_width(c);
        if used + w + 3 > max {
            break;
        }
        out.push(c);
        used += w;
    }
    out.push_str("...");
    out
}

/// Upper-case the first character, leaving the rest alone.
pub(crate) fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(toks: &[Tok], first: usize, rest: usize) -> Vec<String> {
        wrap(toks, first, rest).iter().map(|l| l.render(Styling::plain())).collect()
    }

    #[test]
    fn widths_are_display_columns() {
        assert_eq!(width("abc"), 3);
        assert_eq!(width("日本語"), 6);
        assert_eq!(width("café"), 4);
        assert_eq!(width("e\u{301}"), 1);
    }

    #[test]
    fn control_characters_are_replaced() {
        assert!(matches!(sanitize("plain text, ünïcödé, 日本語"), Cow::Borrowed(_)));
        assert_eq!(sanitize("a\x1b[2Jb"), "a\u{fffd}[2Jb");
        assert_eq!(sanitize("\x1b]0;title\x07"), "\u{fffd}]0;title\u{fffd}");
        assert_eq!(sanitize("one\ntwo\r\n"), "one\u{fffd}two\u{fffd}\u{fffd}");
        assert_eq!(sanitize("a\tb"), "a    b");
        // DEL and the C1 range (CSI as a single character) too.
        assert_eq!(sanitize("x\x7fy\u{9b}31mz\u{85}"), "x\u{fffd}y\u{fffd}31mz\u{fffd}");
        assert_eq!(sanitize("\0"), "\u{fffd}");
    }

    #[test]
    fn rich_text_cannot_hold_control_characters() {
        let rich = Rich::of(Role::Literal, "de\x1b[31mploy").with(Role::Plain, "\x07 ok\n");
        assert_eq!(rich.render(Styling::plain()), "de\u{fffd}[31mploy\u{fffd} ok\u{fffd}");
        assert_eq!(rich.render(Styling::colored()), "\x1b[1;36mde\u{fffd}[31mploy\x1b[0m\u{fffd} ok\u{fffd}");
        // Widths are those of what is shown.
        assert_eq!(rich.width(), 16);
        assert_eq!(width("a\x1bb"), 3);
        assert_eq!(width("a\tb"), 6);
        assert_eq!(char_width('\x1b'), 1);
        assert_eq!(char_width('\t'), 4);
        // Also when built up in pieces, and through prose.
        let mut rich = Rich::new();
        rich.push(Role::Plain, "\x1b");
        rich.push(Role::Plain, "[2J");
        assert_eq!(rich.render(Styling::plain()), "\u{fffd}[2J");
        let wrapped = wrap(&prose("clear \x1b[2J the\x07 screen\nand\x1b]0;x\x07 more", Role::Plain), 80, 80);
        assert_eq!(
            wrapped[0].render(Styling::plain()),
            "clear \u{fffd}[2J the\u{fffd} screen and\u{fffd}]0;x\u{fffd} more"
        );
    }

    #[test]
    fn wraps_greedily() {
        let toks = prose("the quick brown fox jumps over the lazy dog", Role::Plain);
        assert_eq!(lines(&toks, 15, 15), ["the quick brown", "fox jumps over", "the lazy dog"]);
        assert_eq!(lines(&toks, 9, 20), ["the quick", "brown fox jumps over", "the lazy dog"]);
    }

    #[test]
    fn wide_text_wraps_by_columns() {
        let toks = prose("日本語 日本語 日本語", Role::Plain);
        assert_eq!(lines(&toks, 13, 13), ["日本語 日本語", "日本語"]);
        assert_eq!(lines(&toks, 12, 12), ["日本語", "日本語", "日本語"]);
    }

    #[test]
    fn text_without_spaces_breaks_between_wide_characters() {
        let toks = prose("説明: 日本語の説明文はどこでも折り返せます", Role::Plain);
        let wrapped = lines(&toks, 16, 16);
        assert_eq!(wrapped, ["説明: 日本語の説", "明文はどこでも折", "り返せます"]);
        assert!(wrapped.iter().all(|l| width(l) <= 16));
    }

    #[test]
    fn overlong_units_overflow_on_their_own_line() {
        let toks = prose("see https://example.com/a/very/long/url now", Role::Plain);
        assert_eq!(lines(&toks, 10, 10), ["see", "https://example.com/a/very/long/url", "now"]);
    }

    #[test]
    fn prose_keeps_paragraphs_lists_and_indented_lines() {
        let text = "First line\ncontinues here.\n\n\nSecond paragraph:\n- one\n- two\n    code --flag\nafter";
        let toks = prose(text, Role::Plain);
        assert_eq!(
            lines(&toks, 40, 40),
            ["First line continues here.", "", "Second paragraph:", "- one", "- two", "    code --flag", "after"]
        );
    }

    #[test]
    fn units_are_not_split_unless_they_cannot_fit() {
        let toks = vec![Tok::word(Role::Plain, "Instances"), Tok::word(Role::Dim, "[default: 2]")];
        assert_eq!(lines(&toks, 14, 14), ["Instances", "[default: 2]"]);
        // Too long for any line: it starts its own and breaks at spaces.
        let toks =
            vec![Tok::word(Role::Plain, "Colour"), Tok::word(Role::Dim, "[possible values: auto, always, never]")];
        assert_eq!(lines(&toks, 24, 24), ["Colour", "[possible values: auto,", "always, never]"]);
        // What follows carries on after it.
        let toks = vec![Tok::word(Role::Dim, "[possible values: auto, always, never]"), Tok::word(Role::Dim, "[x]")];
        assert_eq!(lines(&toks, 24, 24), ["[possible values: auto,", "always, never] [x]"]);
    }

    #[test]
    fn code_spans_are_kept_whole() {
        let toks = prose("it goes before the recipe name: `jig -n r` and then some", Role::Plain);
        assert_eq!(lines(&toks, 36, 36), ["it goes before the recipe name:", "`jig -n r` and then some"]);
        // Also inside a unit that has to be broken.
        let note = vec![Tok::word(Role::Plain, "Branch"), Tok::word(Role::Dim, "[values from: `printf 'a\\nb\\n'`]")];
        assert_eq!(lines(&note, 22, 22), ["Branch", "[values from:", "`printf 'a\\nb\\n'`]"]);
        // A span longer than the line is broken at its spaces after all.
        let toks = prose("run `jig --dry-run deploy prod --replicas 4` now", Role::Plain);
        assert_eq!(lines(&toks, 20, 20), ["run", "`jig --dry-run", "deploy prod", "--replicas 4` now"]);
        // A stray backtick does not swallow the rest of the text.
        let toks = prose("a ` b c d e f g h", Role::Plain);
        assert_eq!(lines(&toks, 9, 9), ["a ` b c d", "e f g h"]);
        // Spans do not reach across paragraphs or verbatim lines.
        let toks = prose("open `span\n\n    keep   this `as is\nclose` it", Role::Plain);
        assert_eq!(lines(&toks, 40, 40), ["open `span", "", "    keep   this `as is", "close` it"]);
    }

    fn row(left: &str, right: &str) -> Row {
        Row { left: Rich::plain(left), right: prose(right, Role::Plain) }
    }

    fn table(rows: &[Row], width: usize) -> String {
        let mut out = String::new();
        Layout::fit(rows, 2, width).push_rows(&mut out, rows, Styling::plain());
        out
    }

    #[test]
    fn rows_align_and_wrap_with_hanging_indent() {
        let rows =
            [row("build", "Compile the project"), row("test [FILTER]", "Run the test suite, in parallel, with care")];
        assert_eq!(
            table(&rows, 44),
            "  build          Compile the project\n  test [FILTER]  Run the test suite, in\n                 parallel, with care\n"
        );
    }

    #[test]
    fn a_wide_term_puts_its_description_on_the_next_line() {
        let rows = [row("-j, --jobs <INT>", "Threads"), row("--a-very-long-option-name <VALUE>", "Described below")];
        assert_eq!(
            table(&rows, 60),
            "  -j, --jobs <INT>  Threads\n  --a-very-long-option-name <VALUE>\n                    Described below\n"
        );
    }

    #[test]
    fn rows_without_description_have_no_trailing_space() {
        assert_eq!(table(&[row("shell", ""), row("migrate", "Apply")], 60), "  shell\n  migrate  Apply\n");
    }

    #[test]
    fn very_narrow_output_stacks_every_row() {
        let rows = [row("--replicas <INT>", "Instances to run")];
        assert_eq!(table(&rows, 30), "  --replicas <INT>\n        Instances to run\n");
    }

    #[test]
    fn truncation() {
        assert_eq!(truncate("short", 10), "short");
        assert_eq!(truncate("a rather long command", 12), "a rather ...");
        assert_eq!(truncate("日本語日本語日本語", 9), "日本語...");
    }

    #[test]
    fn capitalization() {
        assert_eq!(capitalize("deploy"), "Deploy");
        assert_eq!(capitalize("CI"), "CI");
        assert_eq!(capitalize("élan"), "Élan");
        assert_eq!(capitalize(""), "");
    }
}
