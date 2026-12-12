//! Recipe bodies: raw script text with interpolations.

use crate::lexer::Kind;
use crate::parser::{Delim, DelimKind, InterpCtx, PResult, Parser};
use jig_model::ast::{Body, Fragment, InterpKind, Interpolation};
use jig_model::{Diagnostic, Span, Spanned};

struct Line {
    start: usize,
    /// End of the content, before the line terminator.
    end: usize,
    blank: bool,
}

/// Accumulates fragments, merging adjacent text. Fragment spans are
/// contiguous: each starts where the previous one ended.
struct Fragments {
    file: jig_model::FileId,
    done: Vec<Fragment>,
    text: String,
    /// Where the pending text starts in the source.
    start: usize,
    /// Where the source consumed so far ends.
    end: usize,
}

impl Fragments {
    /// Appends `text`, which accounts for the source up to `end`.
    fn push_text(&mut self, text: &str, end: usize) {
        if !text.is_empty() {
            self.text.push_str(text);
            self.end = end;
        }
    }

    fn push_interpolation(&mut self, interpolation: Interpolation) {
        self.flush();
        self.start = interpolation.span.end as usize;
        self.end = self.start;
        self.done.push(Fragment::Interpolation(interpolation));
    }

    fn flush(&mut self) {
        if !self.text.is_empty() {
            let span = Span::new(self.file, self.start, self.end);
            self.done.push(Fragment::Text(Spanned::new(std::mem::take(&mut self.text), span)));
        }
        self.start = self.end;
    }
}

fn is_blank(b: u8) -> bool {
    b == b' ' || b == b'\t'
}

impl<'s> Parser<'s> {
    /// Parses the body that follows a recipe header. `self.pos` is at the
    /// start of the line after the header; `header_end` is where the header's
    /// last token ended. Leaves `self.pos` at the first line that is not part
    /// of the body.
    pub(crate) fn body(&mut self, header_end: usize) -> PResult<Body> {
        let len = self.src.len();
        let mut lines: Vec<Line> = Vec::new();
        let mut p = self.pos;
        while p < len {
            let (end, next) = self.line_bounds(p);
            let blank = self.bytes[p..end].iter().all(|b| is_blank(*b));
            if !blank && !is_blank(self.bytes[p]) {
                break;
            }
            lines.push(Line { start: p, end, blank });
            p = next;
        }
        let body_end = p;

        // Blank lines around the script are not part of it.
        while lines.last().is_some_and(|l| l.blank) {
            lines.pop();
        }
        let leading = lines.iter().take_while(|l| l.blank).count();
        lines.drain(..leading);
        let (Some(first), Some(last)) = (lines.first(), lines.last()) else {
            self.pos = body_end;
            return Ok(Body { fragments: Vec::new(), span: Span::empty(self.file, header_end) });
        };

        let indent_len = self.bytes[first.start..first.end].iter().take_while(|b| is_blank(**b)).count();
        let indent = self.slice(first.start, first.start + indent_len);
        let body_span = self.span(first.start + indent_len, last.end);
        let last_end = last.end;

        let body_start = first.start + indent_len;
        let mut out =
            Fragments { file: self.file, done: Vec::new(), text: String::new(), start: body_start, end: body_start };
        for (i, line) in lines.iter().enumerate() {
            if line.blank {
                out.push_text("\n", line.end);
                continue;
            }
            if !self.slice(line.start, line.end).starts_with(indent) {
                let d = self.indentation_error(line, &lines[0], indent);
                self.pos = last_end;
                return Err(self.fail(d));
            }
            let mut p = line.start + indent_len;
            if i > 0 {
                // The line break, together with the indentation it is followed by.
                out.push_text("\n", p);
            }
            let mut run = p;
            while p < line.end {
                if self.bytes[p] != b'{' || p + 1 >= line.end || self.bytes[p + 1] != b'{' {
                    p += 1;
                    continue;
                }
                out.push_text(self.slice(run, p), p);
                if p + 3 < line.end && self.bytes[p + 2] == b'{' && self.bytes[p + 3] == b'{' {
                    out.push_text("{{", p + 4);
                    p += 4;
                } else {
                    let interpolation = self.body_interpolation(p, line.end);
                    self.limit = len;
                    out.push_interpolation(interpolation?);
                    p = self.pos;
                }
                run = p;
            }
            out.push_text(self.slice(run, line.end), line.end);
        }
        out.flush();
        self.pos = body_end;
        Ok(Body { fragments: out.done, span: body_span })
    }

    /// `{{expr}}`, `{{{expr}}}` or `{{--name}}` at `start`, which must close
    /// before `line_end`. Leaves `self.pos` after the closing braces and
    /// `self.limit` at `line_end`; the caller restores the limit.
    fn body_interpolation(&mut self, start: usize, line_end: usize) -> PResult<Interpolation> {
        self.limit = line_end;
        let braces = if self.byte(start + 2) == Some(b'{') { 3 } else { 2 };
        self.pos = start + braces;
        self.prev_start = start;
        self.prev_end = self.pos;
        self.delims.clear();
        self.delims.push(Delim { kind: DelimKind::Interp(InterpCtx::Body), start, len: braces });
        if self.at_interp_close(braces) {
            return Err(self.empty_interpolation(start, braces, InterpCtx::Body));
        }
        let t = self.peek();
        let kind = if braces == 2 && t.kind == Kind::DashDash {
            self.advance(t);
            InterpKind::Forward(self.ident("an option name after `--`")?)
        } else if braces == 3 {
            InterpKind::Raw(self.expr()?)
        } else {
            InterpKind::Quoted(self.expr()?)
        };
        self.close_interp(braces, InterpCtx::Body)?;
        Ok(Interpolation { kind, span: self.span(start, self.pos) })
    }

    /// A body line does not start with the indentation of the first line.
    fn indentation_error(&self, line: &Line, first: &Line, indent: &str) -> Diagnostic {
        let lead_len = self.bytes[line.start..line.end].iter().take_while(|b| is_blank(**b)).count();
        let lead = self.slice(line.start, line.start + lead_len);
        let line_span = self.span(line.start, line.start + lead_len);
        let first_span = self.span(first.start, first.start + indent.len());
        if indent.starts_with(lead) {
            let wanted = match (indent.bytes().all(|b| b == b' '), indent.bytes().all(|b| b == b'\t')) {
                (true, _) => format!("{} space{}", indent.len(), if indent.len() == 1 { "" } else { "s" }),
                (_, true) => format!("{} tab{}", indent.len(), if indent.len() == 1 { "" } else { "s" }),
                _ => "the same whitespace".to_string(),
            };
            return Diagnostic::error("body line is indented less than the first line of the body")
                .with_label(line_span, "not indented enough")
                .with_label(first_span, "the first line sets the indentation of the body")
                .with_help(format!("indent this line by at least {wanted}"));
        }
        let describe = |s: &str| match (s.contains(' '), s.contains('\t')) {
            (true, true) => "a mix of tabs and spaces",
            (false, true) => "tabs",
            _ => "spaces",
        };
        Diagnostic::error("inconsistent indentation in recipe body")
            .with_label(line_span, format!("indented with {}", describe(lead)))
            .with_label(first_span, format!("the first line is indented with {}", describe(indent)))
            .with_help("start every line of a body with the same whitespace as its first line")
    }
}
