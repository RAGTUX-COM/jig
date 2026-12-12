//! Parser state, diagnostics plumbing, the top-level line loop and recovery.
//!
//! The grammar itself lives in the sibling modules, each of which adds
//! methods to [`Parser`]: `items`, `params`, `expr` and `body`.

use crate::lexer::{Kind, LexError, Token, is_ident_start, lex};
use jig_model::ast::{Ident, Item};
use jig_model::{Diagnostic, FileId, Span, Spanned};

/// What precedes the current line at the top level; used to explain a line
/// that is indented where no body is open.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Before {
    /// A recipe, possibly followed by blank lines.
    Recipe,
    /// A recipe and then a comment in column one, at this offset.
    RecipeThenComment(usize),
    /// A variable or setting on the line directly above.
    Value,
    Other,
}

/// Marker for "a diagnostic has been recorded; abandon the current item".
#[derive(Debug)]
pub(crate) struct Reported;

pub(crate) type PResult<T> = Result<T, Reported>;

/// How deep brackets, interpolations, `!` and `else if` may nest. Bounds the
/// parser's own recursion.
pub(crate) const MAX_NESTING: u32 = 64;

/// How deep an expression tree may be, counting chains of binary operators.
/// Bounds the recursion of everything that later walks or drops the tree.
pub(crate) const MAX_EXPR_DEPTH: u32 = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InterpCtx {
    Body,
    String,
    Backtick,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DelimKind {
    Paren,
    Bracket,
    Brace,
    Interp(InterpCtx),
}

/// An open delimiter. While any is open, line ends are insignificant.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Delim {
    pub kind: DelimKind,
    pub start: usize,
    pub len: usize,
}

pub(crate) struct Parser<'s> {
    pub(crate) src: &'s str,
    pub(crate) bytes: &'s [u8],
    pub(crate) file: FileId,
    /// Where the next token is lexed from; always before its leading trivia.
    pub(crate) pos: usize,
    /// Lexing stops here. Normally the end of the source; the end of the
    /// current line while inside a body interpolation.
    pub(crate) limit: usize,
    /// Offset of the first character after an optional byte order mark.
    start: usize,
    pub(crate) prev_start: usize,
    /// End of the most recently consumed token.
    pub(crate) prev_end: usize,
    pub(crate) delims: Vec<Delim>,
    pub(crate) nesting: u32,
    /// Depth of the expression tree most recently built.
    pub(crate) depth: u32,
    /// While set, `name (` with a space is not a call. Used for the
    /// juxtaposed arguments of a dependency.
    pub(crate) call_adjacent: bool,
    /// Start and end of the most recent string literal that spans lines.
    pub(crate) multiline_string: Option<(usize, usize)>,
    /// Name of the most recent recipe if it has no body, with the offset of
    /// the line after its header.
    pub(crate) bodyless: Option<(String, usize)>,
    /// Set when an attribute line fails to parse: recovery then also skips
    /// the item the attributes were attached to.
    pub(crate) skip_attached_item: bool,
    pub(crate) diags: Vec<Diagnostic>,
}

impl<'s> Parser<'s> {
    pub(crate) fn new(file: FileId, src: &'s str) -> Self {
        let start = if src.starts_with('\u{feff}') { '\u{feff}'.len_utf8() } else { 0 };
        Parser {
            src,
            bytes: src.as_bytes(),
            file,
            pos: start,
            limit: src.len(),
            start,
            prev_start: start,
            prev_end: start,
            delims: Vec::new(),
            nesting: 0,
            depth: 0,
            call_adjacent: false,
            multiline_string: None,
            bodyless: None,
            skip_attached_item: false,
            diags: Vec::new(),
        }
    }

    // ---- positions and text -------------------------------------------------

    pub(crate) fn span(&self, start: usize, end: usize) -> Span {
        Span::new(self.file, start, end)
    }

    pub(crate) fn tspan(&self, t: Token) -> Span {
        self.span(t.start, t.end)
    }

    /// An empty span just after the last consumed token: where something is missing.
    pub(crate) fn here(&self) -> Span {
        Span::empty(self.file, self.prev_end)
    }

    /// The span of the last consumed token.
    pub(crate) fn prev_span(&self) -> Span {
        self.span(self.prev_start, self.prev_end)
    }

    pub(crate) fn slice(&self, start: usize, end: usize) -> &'s str {
        self.src.get(start..end).unwrap_or("")
    }

    pub(crate) fn text(&self, t: Token) -> &'s str {
        self.slice(t.start, t.end)
    }

    /// The byte at `i`, or `None` at or beyond the lexing limit.
    pub(crate) fn byte(&self, i: usize) -> Option<u8> {
        if i < self.limit { self.bytes.get(i).copied() } else { None }
    }

    /// For the line containing `p`: the end of its content (before the line
    /// terminator) and the start of the next line.
    pub(crate) fn line_bounds(&self, p: usize) -> (usize, usize) {
        let p = p.min(self.bytes.len());
        match self.bytes[p..].iter().position(|b| *b == b'\n') {
            Some(i) => {
                let nl = p + i;
                let end = if nl > p && self.bytes[nl - 1] == b'\r' { nl - 1 } else { nl };
                (end, nl + 1)
            }
            None => (self.bytes.len(), self.bytes.len()),
        }
    }

    pub(crate) fn is_line_start(&self, p: usize) -> bool {
        p <= self.start || self.bytes.get(p - 1) == Some(&b'\n')
    }

    /// Whether only spaces and tabs lie between `p` and the start of its line.
    pub(crate) fn only_blank_before(&self, p: usize) -> bool {
        let mut p = p.min(self.bytes.len());
        while p > self.start && matches!(self.bytes[p - 1], b' ' | b'\t') {
            p -= 1;
        }
        self.is_line_start(p)
    }

    // ---- tokens ---------------------------------------------------------------

    pub(crate) fn peek(&self) -> Token {
        lex(self.src, self.pos, self.limit, self.delims.is_empty())
    }

    pub(crate) fn advance(&mut self, t: Token) {
        self.pos = t.end;
        self.prev_start = t.start;
        self.prev_end = t.end;
    }

    /// Consumes the next token if it is of `kind`.
    pub(crate) fn eat(&mut self, kind: Kind) -> Option<Token> {
        let t = self.peek();
        if t.kind == kind {
            self.advance(t);
            Some(t)
        } else {
            None
        }
    }

    /// Consumes the next token, which the caller has checked is an opening delimiter.
    pub(crate) fn open(&mut self, kind: DelimKind) -> Token {
        let t = self.peek();
        self.advance(t);
        self.delims.push(Delim { kind, start: t.start, len: t.end - t.start });
        t
    }

    /// Consumes the closing token of the innermost open delimiter.
    pub(crate) fn close(&mut self, kind: Kind, what: &str) -> PResult<Token> {
        let t = self.peek();
        if t.kind == kind {
            self.advance(t);
            self.delims.pop();
            Ok(t)
        } else {
            Err(self.fail_unexpected(what))
        }
    }

    pub(crate) fn ident_of(&self, t: Token) -> Ident {
        Spanned::new(self.text(t).to_string(), self.tspan(t))
    }

    pub(crate) fn ident(&mut self, what: &str) -> PResult<Ident> {
        let t = self.peek();
        if t.kind == Kind::Ident {
            self.advance(t);
            Ok(self.ident_of(t))
        } else {
            Err(self.fail_unexpected(what))
        }
    }

    /// Consumes the end of the line (or accepts the end of the file).
    pub(crate) fn end_of_line(&mut self, what: &str) -> PResult<()> {
        let t = self.peek();
        match t.kind {
            Kind::Newline => {
                self.pos = t.end;
                Ok(())
            }
            Kind::Eof => Ok(()),
            _ => Err(self.fail_unexpected(what)),
        }
    }

    /// Guards recursion; pair every successful call with `self.nesting -= 1`.
    pub(crate) fn enter(&mut self) -> PResult<()> {
        if self.nesting >= MAX_NESTING {
            return Err(self.nested_too_deeply());
        }
        self.nesting += 1;
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn nested_too_deeply(&mut self) -> Reported {
        let t = self.peek();
        let span = if t.end > t.start { self.tspan(t) } else { self.prev_span() };
        let d = Diagnostic::error("expression is nested too deeply")
            .with_label(span, format!("more than {MAX_NESTING} levels of nesting"));
        self.fail(d)
    }

    // ---- diagnostics ------------------------------------------------------------

    pub(crate) fn fail(&mut self, d: Diagnostic) -> Reported {
        self.diags.push(d);
        Reported
    }

    /// Records [`unexpected`](Self::unexpected). Kept out of line so that
    /// the diagnostic does not take up room in every caller's stack frame.
    #[cold]
    #[inline(never)]
    pub(crate) fn fail_unexpected(&mut self, what: &str) -> Reported {
        let d = self.unexpected(what);
        self.fail(d)
    }

    /// How a token reads in "found ..." position.
    pub(crate) fn describe(&self, t: Token) -> String {
        match t.kind {
            Kind::Newline => "end of line".to_string(),
            Kind::Eof if self.limit < self.src.len() => "end of line".to_string(),
            Kind::Eof => "end of file".to_string(),
            _ => format!("`{}`", clip(self.text(t))),
        }
    }

    /// The innermost open interpolation, if any.
    pub(crate) fn open_interp(&self) -> Option<(Delim, InterpCtx)> {
        self.delims.iter().rev().find_map(|d| match d.kind {
            DelimKind::Interp(ctx) => Some((*d, ctx)),
            _ => None,
        })
    }

    pub(crate) fn interp_help(ctx: InterpCtx) -> &'static str {
        match ctx {
            InterpCtx::Body | InterpCtx::Backtick => {
                "close the interpolation with `}}`, or write `{{{{` for a literal `{{`"
            }
            InterpCtx::String => "close the interpolation with `}}`, or write `\\{{` for a literal `{{`",
        }
    }

    /// The diagnostic for the next token not being `what` (a phrase such as
    /// "`,` or `)`" or "an expression").
    ///
    /// The result is specialised for lexical errors, for delimiters left
    /// open at the end of the file or at something that looks like a new
    /// item, and for errors just after a string that spans lines.
    pub(crate) fn unexpected(&self, what: &str) -> Diagnostic {
        let t = self.peek();
        if let Kind::Error(e) = t.kind {
            return self.lex_error(t, e);
        }
        if let Some(open) = self.runaway(t) {
            return self.unclosed(open, what);
        }
        let span = if matches!(t.kind, Kind::Newline | Kind::Eof) { self.here() } else { self.tspan(t) };
        let mut d = Diagnostic::error(format!("expected {what}, found {}", self.describe(t)))
            .with_label(span, format!("expected {what}"));
        if let Some((open, _)) = self.open_interp() {
            d = d.with_label(self.span(open.start, open.start + open.len), "interpolation starts here");
        } else if let Some((start, end)) = self.multiline_string
            && end == self.prev_end
        {
            d = d.with_label(
                self.span(start, start + 1),
                "this string spans several lines; is its closing quote missing?",
            );
        }
        if t.kind == Kind::Dash {
            d = d.with_help("there is no `-` operator; a negative number is written without a space, as in `-5`");
        }
        d
    }

    /// Decides whether the unexpected token `t` is best explained by the
    /// innermost open delimiter never having been closed. That is so at the
    /// end of the file, at a token in column one (which looks like the next
    /// item), and at a token on a later line when everything from the
    /// opening delimiter to the last token read was on a single line.
    pub(crate) fn runaway(&self, t: Token) -> Option<Delim> {
        let open = *self.delims.last()?;
        if t.kind == Kind::Eof {
            return Some(open);
        }
        if matches!(t.kind, Kind::RParen | Kind::RBracket | Kind::RBrace | Kind::Error(_)) {
            return None;
        }
        if self.is_line_start(t.start) {
            return Some(open);
        }
        let has_newline = |a: usize, b: usize| self.bytes.get(a..b).is_some_and(|s| s.contains(&b'\n'));
        (!has_newline(open.start, self.prev_end) && has_newline(self.prev_end, t.start)).then_some(open)
    }

    fn unclosed(&self, open: Delim, what: &str) -> Diagnostic {
        let open_span = self.span(open.start, open.start + open.len);
        let (ch, closer) = match open.kind {
            DelimKind::Interp(ctx) => {
                return Diagnostic::error("unterminated interpolation")
                    .with_label(self.here(), format!("expected {what}"))
                    .with_label(open_span, "interpolation starts here")
                    .with_help(Self::interp_help(ctx));
            }
            DelimKind::Paren => ('(', ')'),
            DelimKind::Bracket => ('[', ']'),
            DelimKind::Brace => ('{', '}'),
        };
        Diagnostic::error(format!("unclosed `{ch}`"))
            .with_label(self.here(), format!("expected {what}"))
            .with_label(open_span, format!("unclosed `{ch}` opened here"))
            .with_help(format!("add the missing `{closer}`"))
    }

    fn lex_error(&self, t: Token, e: LexError) -> Diagnostic {
        let span = self.tspan(t);
        let text = clip(self.text(t));
        let mut d = match e {
            LexError::Char(c) => {
                let shown = if c.is_control() { c.escape_default().to_string() } else { c.to_string() };
                let d = Diagnostic::error(format!("unexpected character `{shown}`")).with_label(span, "not valid here");
                match c {
                    '&' => d.with_help("logical and is written `&&`"),
                    '\\' => d.with_help(
                        "a line cannot be continued with `\\`; line ends are ignored inside `( )` and `[ ]`",
                    ),
                    '<' | '>' => d.with_help("values can only be compared with `==` and `!=`"),
                    '*' | '%' => d.with_help("the only arithmetic operator is `+`"),
                    c if c.is_alphabetic() => d.with_help("names are made of ASCII letters, digits, `_` and `-`"),
                    _ => d,
                }
            }
            LexError::BadNumber => {
                let d = Diagnostic::error(format!("invalid number `{text}`"))
                    .with_label(span, "not a valid integer or float");
                let digits = text.trim_start_matches('-').trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
                let exponent = digits.len() > 1
                    && digits.starts_with(['e', 'E'])
                    && digits[1..].bytes().all(|b| b.is_ascii_digit() || b == b'-');
                if exponent {
                    d.with_help("exponents are not supported; write the number out in full")
                } else {
                    d.with_help("a name must start with a letter or `_`")
                }
            }
            LexError::IntRange => Diagnostic::error(format!("integer `{text}` is out of range"))
                .with_label(span, "does not fit in a 64-bit integer"),
            LexError::FloatRange => {
                Diagnostic::error(format!("float `{text}` is out of range")).with_label(span, "not a finite number")
            }
        };
        if let Some((open, ctx)) = self.open_interp() {
            d = d.with_label(self.span(open.start, open.start + open.len), "interpolation starts here");
            if d.help.is_none() && matches!(e, LexError::Char(_)) {
                d = d.with_help(Self::interp_help(ctx));
            }
        }
        d
    }

    // ---- the top-level loop -------------------------------------------------------

    pub(crate) fn parse_file(mut self) -> (Vec<Item>, Vec<Diagnostic>) {
        let mut items = Vec::new();
        let mut doc: Vec<&'s str> = Vec::new();
        let mut before = Before::Other;
        let first_line = self.pos;
        while self.pos < self.src.len() {
            let line = self.pos;
            let (content_end, next) = self.line_bounds(line);
            let text = self.slice(line, content_end);
            let content = text.trim_start_matches([' ', '\t']);
            let indent = text.len() - content.len();
            if content.is_empty() {
                doc.clear();
                if before == Before::Value {
                    before = Before::Other;
                }
                self.pos = next;
            } else if content.starts_with('#') {
                // Only a comment in column one can be a doc line, and a
                // `#!` on the first line of the file is not a comment at all.
                if indent == 0 && !(line == first_line && text.starts_with("#!")) {
                    doc.push(text);
                } else {
                    doc.clear();
                }
                before = match before {
                    Before::Recipe if indent == 0 => Before::RecipeThenComment(line),
                    Before::RecipeThenComment(at) => Before::RecipeThenComment(at),
                    _ => Before::Other,
                };
                self.pos = next;
            } else if indent > 0 {
                doc.clear();
                let d = self.unexpected_indentation(line, indent);
                self.diags.push(match before {
                    Before::RecipeThenComment(at) => d
                        .with_label(self.span(at, at + 1), "this comment in column one ended the body of the recipe")
                        .with_help("indent the comment to keep it, and the lines after it, in the body"),
                    Before::Value => d.with_help("to continue an expression on the next line, wrap it in parentheses"),
                    _ => d,
                });
                before = Before::Other;
                self.pos = content_end;
                self.recover();
            } else {
                let bodyless = self.bodyless.take().filter(|(_, at)| *at == line);
                self.reset();
                self.prev_start = line;
                self.prev_end = line;
                match self.item(std::mem::take(&mut doc)) {
                    Ok(item) => {
                        before = match item {
                            Item::Recipe(_) => Before::Recipe,
                            Item::Variable(_) | Item::Setting(_) => Before::Value,
                            _ => Before::Other,
                        };
                        items.push(item);
                    }
                    Err(Reported) => {
                        before = Before::Other;
                        if let Some((recipe, _)) = bodyless {
                            self.hint_unindented_body(&recipe);
                        }
                        self.recover();
                    }
                }
            }
            if self.pos <= line {
                // Unreachable by construction; guarantees termination regardless.
                self.pos = next.max(line + 1);
            }
        }
        (items, self.diags)
    }

    fn reset(&mut self) {
        self.delims.clear();
        self.limit = self.src.len();
        self.nesting = 0;
        self.call_adjacent = false;
        self.multiline_string = None;
    }

    pub(crate) fn unexpected_indentation(&self, line: usize, indent: usize) -> Diagnostic {
        Diagnostic::error("unexpected indentation")
            .with_label(self.span(line, line + indent), "this line is indented")
            .with_help("items start in column one; only the lines of a recipe body are indented")
    }

    /// The failed line directly follows a recipe header that has no body:
    /// most likely it was meant to be that body.
    fn hint_unindented_body(&mut self, recipe: &str) {
        let hint = format!("if this line is meant to be the body of `{recipe}`, indent it");
        if let Some(d) = self.diags.last_mut() {
            if d.help.is_none() {
                d.help = Some(hint);
            } else {
                d.notes.push(hint);
            }
        }
    }

    /// Skips to the next line that can start an item: one in column one that
    /// is not blank and does not begin with a closing bracket (which belongs
    /// to the broken item). If the error was inside brackets, the line must
    /// also begin like an item, with a name or `[`; anything else in column
    /// one is taken to be the rest of the bracketed text. Comment lines
    /// directly above the line found are kept, so they still become its doc
    /// comment.
    ///
    /// After a broken attribute line, the item the attributes belong to is
    /// skipped as well, rather than parsed without them.
    fn recover(&mut self) {
        let mut skip_attached = std::mem::take(&mut self.skip_attached_item);
        let in_brackets = !self.delims.is_empty();
        self.reset();
        let len = self.src.len();
        let (_, mut p) = self.line_bounds(self.pos);
        let mut comments: Option<usize> = None;
        while p < len {
            match self.bytes[p] {
                b'#' => {
                    comments.get_or_insert(p);
                }
                b' ' | b'\t' | b'\r' | b'\n' | b')' | b']' | b'}' => comments = None,
                b if in_brackets && !is_ident_start(b) && b != b'[' => comments = None,
                b if skip_attached => {
                    // Further attribute lines, then the item itself.
                    skip_attached = b == b'[';
                    comments = None;
                }
                _ => {
                    self.pos = comments.unwrap_or(p);
                    return;
                }
            }
            p = self.line_bounds(p).1;
        }
        self.pos = len;
    }
}

/// Shortens source text quoted in a message, so that a runaway token cannot
/// produce a message thousands of characters long.
pub(crate) fn clip(text: &str) -> std::borrow::Cow<'_, str> {
    const MAX: usize = 48;
    match text.char_indices().nth(MAX) {
        Some((end, _)) => format!("{}...", &text[..end]).into(),
        None => text.into(),
    }
}

/// Joins comment lines into doc text: the `#` and one following space are
/// removed from each line. Returns `None` if nothing but whitespace remains.
pub(crate) fn doc_text(lines: &[&str]) -> Option<String> {
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let line = line.trim_start_matches([' ', '\t']);
        let line = line.strip_prefix('#').unwrap_or(line);
        let line = line.strip_prefix(' ').unwrap_or(line);
        out.push_str(line.trim_end());
    }
    let out = out.trim_matches('\n');
    if out.trim().is_empty() { None } else { Some(out.to_string()) }
}
