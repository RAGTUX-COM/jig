//! Expressions, including string and backtick literals with interpolations.

use crate::lexer::{Kind, Token, lex};
use crate::parser::{Delim, DelimKind, InterpCtx, MAX_EXPR_DEPTH, PResult, Parser, Reported};
use jig_model::ast::{BinaryOp, Expr, ExprKind, StrPart, UnaryOp};
use jig_model::{Diagnostic, Span, Spanned};

/// A binary operator's precedence level (loosest first) and meaning.
fn binary_op(kind: Kind) -> Option<(u8, BinaryOp)> {
    match kind {
        Kind::OrOr => Some((0, BinaryOp::Or)),
        Kind::AndAnd => Some((1, BinaryOp::And)),
        Kind::EqEq => Some((COMPARISON, BinaryOp::Eq)),
        Kind::BangEq => Some((COMPARISON, BinaryOp::Ne)),
        Kind::Plus => Some((3, BinaryOp::Add)),
        Kind::Slash => Some((3, BinaryOp::Join)),
        _ => None,
    }
}

const COMPARISON: u8 = 2;

// The functions on the recursive path (`expr` -> `binary` -> `operand` ->
// one function per construct -> `expr`) are kept small, and everything that
// builds a diagnostic is a separate cold function, because each level of
// nesting in the source costs one stack frame of each.
impl<'s> Parser<'s> {
    pub(crate) fn expr(&mut self) -> PResult<Expr> {
        self.enter()?;
        let expr = self.binary(0);
        self.nesting -= 1;
        expr
    }

    /// Builds an expression node whose deepest child has depth `child_depth`.
    fn node(&mut self, kind: ExprKind, span: Span, child_depth: u32) -> PResult<Expr> {
        if child_depth >= MAX_EXPR_DEPTH {
            return Err(self.too_deep());
        }
        self.depth = child_depth + 1;
        Ok(Expr { kind, span })
    }

    #[cold]
    #[inline(never)]
    fn too_deep(&mut self) -> Reported {
        let d = Diagnostic::error("expression is nested too deeply")
            .with_label(self.prev_span(), format!("more than {MAX_EXPR_DEPTH} levels of nesting"));
        self.fail(d)
    }

    /// Parses operators of precedence `min` and tighter, by precedence climbing.
    /// All operators are left-associative, except that comparisons do not chain.
    fn binary(&mut self, min: u8) -> PResult<Expr> {
        let mut lhs = self.operand()?;
        loop {
            let t = self.peek();
            let Some((level, op)) = binary_op(t.kind) else { break };
            if level < min {
                break;
            }
            let lhs_depth = self.depth;
            self.advance(t);
            let rhs = self.binary(level + 1)?;
            let depth = lhs_depth.max(self.depth);
            let span = lhs.span.to(rhs.span);
            lhs = self.node(ExprKind::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs) }, span, depth)?;
            if level == COMPARISON {
                let next = self.peek();
                if matches!(binary_op(next.kind), Some((COMPARISON, _))) {
                    return Err(self.chained_comparison(next));
                }
            }
        }
        Ok(lhs)
    }

    #[cold]
    #[inline(never)]
    fn chained_comparison(&mut self, second: Token) -> Reported {
        let d = Diagnostic::error("comparisons cannot be chained")
            .with_label(self.tspan(second), "second comparison")
            .with_help("group one side with parentheses, as in `(a == b) == c`");
        self.fail(d)
    }

    /// `unary` in the grammar: a primary expression, possibly negated.
    fn operand(&mut self) -> PResult<Expr> {
        let t = self.peek();
        match t.kind {
            Kind::Bang => self.not_expr(t),
            Kind::Int(v) => self.leaf(t, ExprKind::Int(v)),
            Kind::Float(v) => self.leaf(t, ExprKind::Float(v)),
            Kind::DQuote => self.string_expr(t, InterpCtx::String),
            Kind::Backtick => self.string_expr(t, InterpCtx::Backtick),
            Kind::SQuote => self.raw_string_expr(t),
            Kind::LBracket => self.list_expr(t),
            Kind::LParen => self.paren_expr(t),
            Kind::Ident => self.name_expr(t),
            _ => Err(self.expected_expr(t)),
        }
    }

    fn leaf(&mut self, t: Token, kind: ExprKind) -> PResult<Expr> {
        self.advance(t);
        self.node(kind, self.tspan(t), 0)
    }

    fn not_expr(&mut self, bang: Token) -> PResult<Expr> {
        self.enter()?;
        self.advance(bang);
        let inner = self.operand();
        self.nesting -= 1;
        let inner = inner?;
        let span = self.span(bang.start, inner.span.end as usize);
        let depth = self.depth;
        self.node(ExprKind::Unary { op: UnaryOp::Not, expr: Box::new(inner) }, span, depth)
    }

    fn string_expr(&mut self, open: Token, ctx: InterpCtx) -> PResult<Expr> {
        let (parts, span, depth) = self.interpolated(open, ctx)?;
        let kind = if ctx == InterpCtx::Backtick { ExprKind::Backtick(parts) } else { ExprKind::Str(parts) };
        self.node(kind, span, depth)
    }

    fn raw_string_expr(&mut self, open: Token) -> PResult<Expr> {
        let s = self.raw_string(open)?;
        self.node(ExprKind::Str(vec![StrPart::Lit(s.node)]), s.span, 0)
    }

    fn list_expr(&mut self, open: Token) -> PResult<Expr> {
        self.open(DelimKind::Bracket);
        let adjacent = std::mem::replace(&mut self.call_adjacent, false);
        let (items, depth) = self.expr_list(Kind::RBracket)?;
        let close = self.close(Kind::RBracket, "`,` or `]`")?;
        self.call_adjacent = adjacent;
        self.node(ExprKind::List(items), self.span(open.start, close.end), depth)
    }

    fn paren_expr(&mut self, open: Token) -> PResult<Expr> {
        self.open(DelimKind::Paren);
        let adjacent = std::mem::replace(&mut self.call_adjacent, false);
        let inner = self.expr()?;
        let depth = self.depth;
        let close = self.close(Kind::RParen, "`)`")?;
        self.call_adjacent = adjacent;
        self.node(ExprKind::Paren(Box::new(inner)), self.span(open.start, close.end), depth)
    }

    /// `true`, `false`, an `if`, a variable or a call.
    fn name_expr(&mut self, name: Token) -> PResult<Expr> {
        match self.text(name) {
            "true" => self.leaf(name, ExprKind::Bool(true)),
            "false" => self.leaf(name, ExprKind::Bool(false)),
            "if" => {
                self.enter()?;
                let adjacent = std::mem::replace(&mut self.call_adjacent, false);
                let expr = self.if_expr(name);
                self.call_adjacent = adjacent;
                self.nesting -= 1;
                expr
            }
            text => {
                self.advance(name);
                let paren = self.peek();
                if paren.kind == Kind::LParen && (!self.call_adjacent || paren.start == name.end) {
                    self.call_expr(name)
                } else {
                    self.node(ExprKind::Var(text.to_string()), self.tspan(name), 0)
                }
            }
        }
    }

    /// The arguments of a call; the name has been consumed and `(` is next.
    fn call_expr(&mut self, name: Token) -> PResult<Expr> {
        self.open(DelimKind::Paren);
        let adjacent = std::mem::replace(&mut self.call_adjacent, false);
        let (args, depth) = self.expr_list(Kind::RParen)?;
        let close = self.close(Kind::RParen, "`,` or `)`")?;
        self.call_adjacent = adjacent;
        let span = self.span(name.start, close.end);
        self.node(ExprKind::Call { name: self.ident_of(name), args }, span, depth)
    }

    /// Comma-separated expressions up to (not including) `close`. A trailing
    /// comma is allowed. Returns the items and their greatest depth.
    fn expr_list(&mut self, close: Kind) -> PResult<(Vec<Expr>, u32)> {
        let mut items = Vec::new();
        let mut depth = 0;
        while self.peek().kind != close {
            items.push(self.expr()?);
            depth = depth.max(self.depth);
            if self.eat(Kind::Comma).is_none() {
                break;
            }
        }
        Ok((items, depth))
    }

    /// `if cond { a } else { b }`, where the `else` branch may be another `if`.
    fn if_expr(&mut self, keyword: Token) -> PResult<Expr> {
        self.advance(keyword);
        let cond = Box::new(self.expr()?);
        let mut depth = self.depth;
        let then = Box::new(self.braced("`{` after the condition")?);
        depth = depth.max(self.depth);

        // `else` may start the next line, even where line ends are significant.
        let mut t = self.peek();
        if t.kind == Kind::Newline {
            let after = lex(self.src, t.start, self.limit, false);
            if after.kind == Kind::Ident && self.text(after) == "else" {
                t = after;
            }
        }
        if t.kind != Kind::Ident || self.text(t) != "else" {
            return Err(self.missing_else());
        }
        self.advance(t);

        let t = self.peek();
        let otherwise = if t.kind == Kind::Ident && self.text(t) == "if" {
            self.enter()?;
            let nested = self.if_expr(t);
            self.nesting -= 1;
            Box::new(nested?)
        } else {
            Box::new(self.braced("`{` or `if` after `else`")?)
        };
        depth = depth.max(self.depth);
        let span = self.span(keyword.start, self.prev_end);
        self.node(ExprKind::If { cond, then, otherwise }, span, depth)
    }

    #[cold]
    #[inline(never)]
    fn missing_else(&mut self) -> Reported {
        let mut d = self.unexpected("`else`");
        if d.help.is_none() {
            d = d.with_help("`if` is an expression, so it always needs an `else` branch");
        }
        self.fail(d)
    }

    /// `{ expr }`
    fn braced(&mut self, what: &str) -> PResult<Expr> {
        if self.peek().kind != Kind::LBrace {
            return Err(self.fail_unexpected(what));
        }
        self.open(DelimKind::Brace);
        let inner = self.expr()?;
        let depth = self.depth;
        self.close(Kind::RBrace, "`}`")?;
        self.depth = depth;
        Ok(inner)
    }

    #[cold]
    #[inline(never)]
    fn expected_expr(&mut self, t: Token) -> Reported {
        let d = self.unexpected("an expression");
        let interp = self.delims.last().and_then(|d| match d.kind {
            DelimKind::Interp(ctx) => Some(ctx),
            _ => None,
        });
        let d = match (t.kind, interp) {
            (Kind::DashDash, Some(InterpCtx::Body)) => {
                d.with_help("to forward an option, use two braces: `{{--name}}`")
            }
            (Kind::DashDash, Some(_)) => {
                d.with_help("options can only be forwarded with `{{--name}}` in a recipe body")
            }
            (Kind::LBrace, Some(InterpCtx::String)) => d.with_help("to write a literal `{{` in a string, use `\\{{`"),
            (Kind::LBrace, Some(InterpCtx::Backtick)) => {
                d.with_help("`{{{expr}}}` is only available in a recipe body; write `{{{{` for a literal `{{`")
            }
            _ => d,
        };
        self.fail(d)
    }

    // ---- strings ------------------------------------------------------------------

    fn finish_string(&mut self, start: usize, end: usize) -> Span {
        self.pos = end;
        self.prev_start = start;
        self.prev_end = end;
        if self.bytes[start..end].contains(&b'\n') {
            self.multiline_string = Some((start, end));
        }
        self.span(start, end)
    }

    #[cold]
    #[inline(never)]
    fn unterminated(&mut self, open: Token, what: &str, quote: char) -> Reported {
        // Recovery continues from the line of the opening quote, not from
        // wherever the runaway literal happened to end.
        self.pos = open.end;
        let d = Diagnostic::error(format!("unterminated {what}"))
            .with_label(self.tspan(open), format!("{what} starts here"))
            .with_help(format!("add a closing `{quote}`"));
        self.fail(d)
    }

    /// `'...'`: no escapes, no interpolation. The next token is the opening quote.
    pub(crate) fn raw_string(&mut self, open: Token) -> PResult<Spanned<String>> {
        let limit = self.limit.min(self.bytes.len());
        let Some(len) = self.bytes[open.end.min(limit)..limit].iter().position(|b| *b == b'\'') else {
            return Err(self.unterminated(open, "string", '\''));
        };
        let close = open.end + len;
        let text = self.slice(open.end, close).replace("\r\n", "\n");
        let span = self.finish_string(open.start, close + 1);
        Ok(Spanned::new(text, span))
    }

    /// A string that must be a plain literal: a path or an enum value.
    /// `expected` reads as "a path string"; `subject` as "a module path".
    pub(crate) fn plain_string(&mut self, expected: &str, subject: &str) -> PResult<Spanned<String>> {
        let t = self.peek();
        match t.kind {
            Kind::SQuote => self.raw_string(t),
            Kind::DQuote => {
                let (mut parts, span, _) = self.interpolated(t, InterpCtx::String)?;
                if let Some(StrPart::Interp(e)) = parts.iter().find(|p| matches!(p, StrPart::Interp(_))) {
                    // Widen the expression's span to take in the braces.
                    let braces = self.span((e.span.start as usize).saturating_sub(2), e.span.end as usize + 2);
                    let label = if self.slice(braces.start as usize, braces.end as usize).starts_with("{{") {
                        braces
                    } else {
                        e.span
                    };
                    let mut d = Diagnostic::error(format!("{subject} cannot contain interpolations"))
                        .with_label(label, "interpolation not allowed here");
                    d = d.with_help(if subject.contains("enum") {
                        "for values computed at run time, use `choices(expr)`"
                    } else {
                        "write the path out in full"
                    });
                    return Err(self.fail(d));
                }
                let text = match parts.pop() {
                    Some(StrPart::Lit(s)) => s,
                    _ => String::new(),
                };
                Ok(Spanned::new(text, span))
            }
            _ => Err(self.fail_unexpected(expected)),
        }
    }

    /// `"..."` or `` `...` ``. The next token is the opening quote.
    ///
    /// Returns the parts, the span including the quotes and the depth of the
    /// deepest interpolated expression. A literal with no interpolation is
    /// exactly one `Lit` part (possibly empty); otherwise no `Lit` is empty.
    pub(crate) fn interpolated(&mut self, open: Token, ctx: InterpCtx) -> PResult<(Vec<StrPart>, Span, u32)> {
        let (quote, what) = if ctx == InterpCtx::Backtick { (b'`', "backtick") } else { (b'"', "string") };
        let mut parts = Vec::new();
        let mut lit = String::new();
        let mut depth = 0;
        let mut p = open.end;
        loop {
            let run = p;
            while self.byte(p).is_some_and(|b| !matches!(b, b'"' | b'`' | b'\\' | b'{' | b'\r')) {
                p += 1;
            }
            lit.push_str(self.slice(run, p));
            let Some(b) = self.byte(p) else {
                return Err(self.unterminated(open, what, quote as char));
            };
            if b == quote {
                p += 1;
                break;
            }
            match b {
                b'\\' if ctx == InterpCtx::String => {
                    let escaped = self.slice(p + 1, self.limit).chars().next();
                    match escaped {
                        Some('n') => lit.push('\n'),
                        Some('t') => lit.push('\t'),
                        Some('r') => lit.push('\r'),
                        Some('\\') => lit.push('\\'),
                        Some('"') => lit.push('"'),
                        Some('{') => lit.push('{'),
                        Some(c) => return Err(self.unknown_escape(open, p, c)),
                        None => return Err(self.unterminated(open, what, quote as char)),
                    }
                    p += 2;
                }
                b'{' if self.byte(p + 1) == Some(b'{') => {
                    if ctx == InterpCtx::Backtick && self.byte(p + 2) == Some(b'{') && self.byte(p + 3) == Some(b'{') {
                        lit.push_str("{{");
                        p += 4;
                        continue;
                    }
                    if !lit.is_empty() {
                        parts.push(StrPart::Lit(std::mem::take(&mut lit)));
                    }
                    let expr = match self.string_interpolation(p, ctx) {
                        Ok(expr) => expr,
                        Err(reported) => {
                            self.skip_rest_of_literal(open, ctx, false);
                            return Err(reported);
                        }
                    };
                    depth = depth.max(self.depth);
                    parts.push(StrPart::Interp(expr));
                    p = self.pos;
                }
                b'\r' if self.byte(p + 1) == Some(b'\n') => {
                    lit.push('\n');
                    p += 2;
                }
                _ => {
                    lit.push(b as char);
                    p += 1;
                }
            }
        }
        if !lit.is_empty() || parts.is_empty() {
            parts.push(StrPart::Lit(lit));
        }
        let span = self.finish_string(open.start, p);
        Ok((parts, span, depth))
    }

    /// After an error inside a string or backtick, moves `self.pos` past its
    /// closing quote, so that recovery does not resume in the middle of a
    /// literal that spans lines and report its remaining lines as items.
    ///
    /// Unless `certain`, the position may be inside an interpolation, where
    /// the next quote is only probably the closing one. Then the search stays
    /// on the current line unless the literal already spans several.
    fn skip_rest_of_literal(&mut self, open: Token, ctx: InterpCtx, certain: bool) {
        let quote = if ctx == InterpCtx::Backtick { b'`' } else { b'"' };
        let any_line = certain || self.bytes.get(open.start..self.pos).is_some_and(|s| s.contains(&b'\n'));
        let mut p = self.pos;
        while let Some(b) = self.byte(p) {
            if b == quote {
                self.pos = p + 1;
                return;
            }
            if b == b'\n' && !any_line {
                return;
            }
            p += if b == b'\\' && ctx == InterpCtx::String { 2 } else { 1 };
        }
    }

    /// `{{ expr }}` inside a string or backtick, starting at `start`. Leaves
    /// `self.pos` after the closing braces.
    fn string_interpolation(&mut self, start: usize, ctx: InterpCtx) -> PResult<Expr> {
        self.enter()?;
        self.pos = start + 2;
        self.prev_start = start;
        self.prev_end = start + 2;
        self.delims.push(Delim { kind: DelimKind::Interp(ctx), start, len: 2 });
        let adjacent = std::mem::replace(&mut self.call_adjacent, false);
        if self.at_interp_close(2) {
            return Err(self.empty_interpolation(start, 2, ctx));
        }
        let expr = self.expr()?;
        let depth = self.depth;
        self.close_interp(2, ctx)?;
        self.call_adjacent = adjacent;
        self.nesting -= 1;
        self.depth = depth;
        Ok(expr)
    }

    /// Whether the next token is the start of `braces` closing braces.
    pub(crate) fn at_interp_close(&self, braces: usize) -> bool {
        let t = self.peek();
        t.kind == Kind::RBrace && (0..braces).all(|i| self.byte(t.start + i) == Some(b'}'))
    }

    /// Consumes the `}}` (or `}}}`) that ends the innermost interpolation.
    pub(crate) fn close_interp(&mut self, braces: usize, ctx: InterpCtx) -> PResult<()> {
        let t = self.peek();
        if !self.at_interp_close(braces) {
            return Err(self.interp_not_closed(braces, ctx));
        }
        self.delims.pop();
        self.pos = t.start + braces;
        self.prev_start = t.start;
        self.prev_end = self.pos;
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn interp_not_closed(&mut self, braces: usize, ctx: InterpCtx) -> Reported {
        let mut d = self.unexpected(if braces == 3 { "`}}}`" } else { "`}}`" });
        if d.help.is_none() {
            d = d.with_help(if braces == 3 {
                "an interpolation opened with `{{{` is closed with `}}}`"
            } else {
                Self::interp_help(ctx)
            });
        }
        self.fail(d)
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn empty_interpolation(&mut self, start: usize, braces: usize, ctx: InterpCtx) -> Reported {
        let t = self.peek();
        let literal = if ctx == InterpCtx::String { "\\{{" } else { "{{{{" };
        let d = Diagnostic::error("empty interpolation")
            .with_label(self.span(start, t.start + braces), "expected an expression between the braces")
            .with_help(format!("for a literal `{{{{`, write `{literal}`"));
        self.fail(d)
    }

    /// Reports the escape `\c` at `backslash` in the string opened by `open`.
    #[cold]
    #[inline(never)]
    fn unknown_escape(&mut self, open: Token, backslash: usize, c: char) -> Reported {
        self.pos = backslash + 1 + c.len_utf8();
        self.skip_rest_of_literal(open, InterpCtx::String, true);
        let span = self.span(backslash, backslash + 1 + c.len_utf8());
        if c == '\n' || c == '\r' {
            let d = Diagnostic::error("unknown escape: `\\` at the end of a line")
                .with_label(self.span(backslash, backslash + 1), "not an escape")
                .with_help("a string may span lines without it; write `\\\\` for a backslash");
            return self.fail(d);
        }
        let shown = if c.is_control() { c.escape_default().to_string() } else { c.to_string() };
        let d = Diagnostic::error(format!("unknown escape `\\{shown}`")).with_label(span, "not an escape");
        let d = match c {
            '\'' => d.with_help("a `'` needs no escape inside a double-quoted string"),
            '$' | '`' => d.with_help(format!("`{c}` needs no escape; write `\\\\` for a backslash")),
            _ => d.with_help(
                "the escapes are `\\n`, `\\t`, `\\r`, `\\\\`, `\\\"` and `\\{`; use a single-quoted string for raw text",
            ),
        };
        self.fail(d)
    }
}
