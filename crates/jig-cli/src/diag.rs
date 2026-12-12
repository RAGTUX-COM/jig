//! rustc-style rendering of [`Diagnostic`]s with source snippets.
//!
//! ```text
//! error: unknown attribute `grup`
//!   --> jigfile:12:2
//!    |
//! 12 | [grup("deploy")]
//!    |  ^^^^ not a known attribute
//!    |
//!    = help: did you mean `group`?
//! ```

use crate::style::{Context, Role, Styling};
use crate::text::{self, Rich};
use jig_model::{Diagnostic, FileId, Label, Severity, SourceFile, SourceMap};
use std::collections::BTreeSet;

/// A multi-line span longer than this has its middle elided.
const MAX_SPAN_LINES: usize = 6;

/// Render diagnostics for stderr, each separated by a blank line, followed
/// by a summary line when there is more than one error.
pub fn render_diagnostics(sources: &SourceMap, diagnostics: &[Diagnostic], ctx: &Context) -> String {
    let mut out = String::new();
    for (i, diagnostic) in diagnostics.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        render_one(&mut out, sources, diagnostic, ctx);
    }
    let errors = diagnostics.iter().filter(|d| d.is_error()).count();
    let warnings = diagnostics.len() - errors;
    if errors > 1 {
        let st = ctx.err;
        out.push('\n');
        st.paint_into(&mut out, Role::Error, "error:");
        let mut summary = format!(" could not load jigfile due to {errors} errors");
        match warnings {
            0 => {}
            1 => summary.push_str("; 1 warning emitted"),
            n => summary.push_str(&format!("; {n} warnings emitted")),
        }
        st.paint_into(&mut out, Role::Bold, &summary);
        out.push('\n');
    }
    out
}

/// A label resolved to lines and display columns.
struct Mark<'a> {
    /// 1-based lines of the first and last character.
    first_line: usize,
    last_line: usize,
    /// 0-based display column where the span starts on `first_line`.
    start_col: usize,
    /// 0-based display column just past the span's end on `last_line`.
    end_col: usize,
    /// 1-based character column of the start, for the location line.
    char_col: usize,
    primary: bool,
    message: &'a str,
}

impl Mark<'_> {
    fn is_multiline(&self) -> bool {
        self.first_line != self.last_line
    }
}

/// The source line as displayed: tabs expanded, control characters
/// replaced, like all other text jig prints.
fn display_line(line: &str) -> String {
    text::sanitize(line).into_owned()
}

/// Display column of byte offset `at` within `line`.
fn display_col(line: &str, at: usize) -> usize {
    let mut at = at.min(line.len());
    while !line.is_char_boundary(at) {
        at -= 1;
    }
    text::width(&display_line(&line[..at]))
}

fn resolve<'a>(file: &SourceFile, label: &'a Label, primary: bool) -> Mark<'a> {
    let source = file.text();
    let bytes = source.as_bytes();
    let floor = |mut at: usize| {
        at = at.min(source.len());
        while !source.is_char_boundary(at) {
            at -= 1;
        }
        at
    };
    let mut start = floor(label.span.start as usize);
    let mut end = floor(label.span.end as usize).max(start);
    // A span that runs up to (or sits on) a line break belongs to the line before it.
    while end > start && matches!(bytes[end - 1], b'\n' | b'\r') {
        end -= 1;
    }
    // An empty span at the very end, after the final newline: point just
    // past the last real line instead of at an empty one.
    if start == end && start == source.len() {
        while start > 0 && matches!(bytes[start - 1], b'\n' | b'\r') {
            start -= 1;
        }
        end = start;
    }
    let (first_line, char_col) = file.line_col(start);
    let (last_line, _) = file.line_col(end);
    Mark {
        first_line,
        last_line,
        start_col: display_col(file.line_text(first_line), start - file.line_start(first_line)),
        end_col: display_col(file.line_text(last_line), end - file.line_start(last_line)),
        char_col,
        primary,
        message: &label.message,
    }
}

fn digits(n: usize) -> usize {
    n.to_string().len()
}

fn render_one(out: &mut String, sources: &SourceMap, diagnostic: &Diagnostic, ctx: &Context) {
    let st = ctx.err;
    let (label, accent) = match diagnostic.severity {
        Severity::Error => ("error", Role::Error),
        Severity::Warning => ("warning", Role::Warning),
    };
    st.paint_into(out, accent, label);
    st.paint_into(out, Role::Bold, &format!(": {}", diagnostic.message));
    out.push('\n');

    // Group labels by file, in order of first appearance.
    let known = sources.files().count() as u32;
    let mut groups: Vec<(FileId, Vec<Mark>)> = Vec::new();
    for (i, label) in diagnostic.labels.iter().enumerate() {
        let id = label.span.file;
        if id.0 >= known {
            continue;
        }
        let mark = resolve(sources.get(id), label, i == 0);
        match groups.iter_mut().find(|(file, _)| *file == id) {
            Some((_, marks)) => marks.push(mark),
            None => groups.push((id, vec![mark])),
        }
    }

    let gutter = groups.iter().flat_map(|(_, marks)| marks).map(|m| digits(m.last_line)).max().unwrap_or(0);
    let snippet = Snippet { st, gutter, accent };
    for (i, (id, marks)) in groups.iter_mut().enumerate() {
        let file = sources.get(*id);
        let at = &marks[0];
        text::pad(out, gutter);
        st.paint_into(out, Role::Gutter, if i == 0 { "-->" } else { ":::" });
        out.push_str(&format!(" {}:{}:{}\n", ctx.display_path(file.path()), at.first_line, at.char_col));
        snippet.render(out, file, marks);
    }

    if diagnostic.help.is_none() && diagnostic.notes.is_empty() {
        return;
    }
    if !groups.is_empty() {
        snippet.blank(out);
    }
    let mut footnote = |role: Role, name: &str, text: &str| {
        text::pad(out, gutter + 1);
        st.paint_into(out, Role::Gutter, "=");
        out.push(' ');
        st.paint_into(out, role, &format!("{name}:"));
        // Continuation lines align under the text.
        let hang = gutter + 3 + name.len() + 2;
        for (i, line) in text.lines().enumerate() {
            if i > 0 {
                text::pad(out, hang - 1);
            }
            out.push(' ');
            out.push_str(&text::sanitize(line));
            out.push('\n');
        }
        if text.is_empty() {
            out.push('\n');
        }
    };
    if let Some(help) = &diagnostic.help {
        footnote(Role::Tip, "help", help);
    }
    for note in &diagnostic.notes {
        footnote(Role::Bold, "note", note);
    }
}

struct Snippet {
    st: Styling,
    /// Width of the line-number column.
    gutter: usize,
    /// Role of the primary label: red for errors, yellow for warnings.
    accent: Role,
}

impl Snippet {
    fn role(&self, mark: &Mark) -> Role {
        if mark.primary { self.accent } else { Role::Gutter }
    }

    /// `   |` with nothing after it.
    fn blank(&self, out: &mut String) {
        text::pad(out, self.gutter + 1);
        self.st.paint_into(out, Role::Gutter, "|");
        out.push('\n');
    }

    /// Start a row: the gutter (line number or blank) and the bar, then
    /// `body` if it is not empty.
    fn row(&self, out: &mut String, number: Option<usize>, body: &Rich) {
        match number {
            Some(n) => self.st.paint_into(out, Role::Gutter, &format!("{n:>width$} |", width = self.gutter)),
            None => {
                text::pad(out, self.gutter + 1);
                self.st.paint_into(out, Role::Gutter, "|");
            }
        }
        if !body.is_empty() {
            out.push(' ');
            body.render_into(out, self.st);
        }
        out.push('\n');
    }

    fn render(&self, out: &mut String, file: &SourceFile, marks: &mut [Mark]) {
        // One multi-line span gets the margin drawing; any others are cut
        // down to their first line.
        let span = marks.iter().position(Mark::is_multiline);
        for (i, mark) in marks.iter_mut().enumerate() {
            if mark.is_multiline() && Some(i) != span {
                mark.last_line = mark.first_line;
                mark.end_col = text::width(&display_line(file.line_text(mark.first_line))).max(mark.start_col + 1);
            }
        }
        let span = span.map(|i| &marks[i]);
        // A span that starts at the first visible character of its line can
        // open with `/` beside the line; otherwise it needs a row of its own.
        let opens_beside = span.is_some_and(|m| {
            let line = file.line_text(m.first_line);
            let indent = line.len() - line.trim_start().len();
            m.start_col <= display_col(line, indent)
        });

        let mut lines: BTreeSet<usize> = BTreeSet::new();
        for mark in marks.iter() {
            if !mark.is_multiline() {
                lines.insert(mark.first_line);
            } else if mark.last_line - mark.first_line < MAX_SPAN_LINES {
                lines.extend(mark.first_line..=mark.last_line);
            } else {
                lines.extend([mark.first_line, mark.first_line + 1, mark.last_line - 1, mark.last_line]);
            }
        }

        self.blank(out);
        let mut previous: Option<usize> = None;
        for &line in &lines {
            if previous.is_some_and(|p| line > p + 1) {
                self.st.paint_into(out, Role::Gutter, "...");
                out.push('\n');
            }
            previous = Some(line);

            // Margin beside the source line.
            let mut body = Rich::new();
            if let Some(m) = span {
                let role = self.role(m);
                if line == m.first_line {
                    body.push(if opens_beside { role } else { Role::Plain }, if opens_beside { "/" } else { " " });
                } else if line > m.first_line && line <= m.last_line {
                    body.push(role, "|");
                } else {
                    body.push(Role::Plain, " ");
                }
                body.push(Role::Plain, " ");
            }
            let shown = display_line(file.line_text(line));
            let mut source = body.clone();
            source.push(Role::Plain, shown.trim_end());
            let source =
                if shown.trim_end().is_empty() && span.is_none_or(|m| line < m.first_line || line > m.last_line) {
                    Rich::new()
                } else {
                    source.trim_end()
                };
            self.row(out, Some(line), &source);

            // Margin beside the annotation rows under this line.
            let inside = span.is_some_and(|m| line >= m.first_line && line <= m.last_line);
            let margin = |open: bool| {
                let mut margin = Rich::new();
                if let Some(m) = span {
                    if open {
                        margin.push(self.role(m), "|");
                    } else {
                        margin.push(Role::Plain, " ");
                    }
                    margin.push(Role::Plain, " ");
                }
                margin
            };

            if let Some(m) = span.filter(|m| line == m.first_line && !opens_beside) {
                let mut row = Rich::plain(" ");
                row.push(self.role(m), format!("{}^", "_".repeat(m.start_col + 1)));
                self.row(out, None, &row);
            }
            let mut singles: Vec<&Mark> = marks.iter().filter(|m| !m.is_multiline() && m.first_line == line).collect();
            singles.sort_by_key(|m| (m.start_col, !m.primary));
            for m in singles {
                let mut row = margin(inside);
                row.push(Role::Plain, " ".repeat(m.start_col));
                let underline = if m.primary { "^" } else { "-" };
                row.push(self.role(m), underline.repeat(m.end_col.saturating_sub(m.start_col).max(1)));
                if !m.message.is_empty() {
                    row.push(self.role(m), format!(" {}", m.message));
                }
                self.row(out, None, &row);
            }
            if let Some(m) = span.filter(|m| line == m.last_line) {
                let mut row = Rich::of(self.role(m), format!("|{}^", "_".repeat(m.end_col.max(1))));
                if !m.message.is_empty() {
                    row.push(self.role(m), format!(" {}", m.message));
                }
                self.row(out, None, &row);
            }
        }
    }
}
