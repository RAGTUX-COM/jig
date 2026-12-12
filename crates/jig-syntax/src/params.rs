//! Recipe parameters and their types.

use crate::lexer::{Kind, LexError, Token, lex};
use crate::parser::{DelimKind, PResult, Parser, clip, doc_text};
use crate::suggest::closest;
use jig_model::ast::{Param, ParamKind, TypeExpr, TypeKind};
use jig_model::{Diagnostic, PathKind, Spanned};

/// The names that can start a type.
const TYPE_NAMES: [&str; 7] = ["string", "int", "float", "bool", "path", "secret", "choices"];

/// What people coming from other languages call our types.
const TYPE_ALIASES: [(&str, &str); 30] = [
    ("str", "string"),
    ("text", "string"),
    ("char", "string"),
    ("varchar", "string"),
    ("integer", "int"),
    ("number", "int"),
    ("num", "int"),
    ("long", "int"),
    ("uint", "int"),
    ("i32", "int"),
    ("i64", "int"),
    ("u32", "int"),
    ("u64", "int"),
    ("usize", "int"),
    ("double", "float"),
    ("real", "float"),
    ("decimal", "float"),
    ("f32", "float"),
    ("f64", "float"),
    ("boolean", "bool"),
    ("flag", "bool"),
    ("switch", "bool"),
    ("file", "path(file)"),
    ("filename", "path(file)"),
    ("dir", "path(dir)"),
    ("directory", "path(dir)"),
    ("folder", "path(dir)"),
    ("pathbuf", "path"),
    ("password", "secret"),
    ("token", "secret"),
];

impl<'s> Parser<'s> {
    /// `( param, ... )`. The next token is the `(`.
    pub(crate) fn params(&mut self) -> PResult<Vec<Param>> {
        self.open(DelimKind::Paren);
        let mut params = Vec::new();
        loop {
            let mut doc = self.comments_above_param();
            if self.peek().kind == Kind::RParen {
                break;
            }
            let mut param = self.param()?;
            let mut trailing = self.trailing_comment();
            let t = self.peek();
            match t.kind {
                Kind::Comma => {
                    self.advance(t);
                    let after_comma = self.trailing_comment();
                    if !after_comma.is_empty() {
                        trailing = after_comma;
                    }
                }
                Kind::RParen => {}
                _ => {
                    let d = self.after_param_error(&param);
                    return Err(self.fail(d));
                }
            }
            doc.extend(trailing);
            param.doc = doc_text(&doc);
            params.push(param);
        }
        self.close(Kind::RParen, "a parameter or `)`")?;
        Ok(params)
    }

    /// Skips the blank space and comments before a parameter, returning the
    /// comment lines directly above it: comments on lines of their own with
    /// no blank line after them.
    fn comments_above_param(&mut self) -> Vec<&'s str> {
        let mut lines = Vec::new();
        let mut p = self.pos;
        let mut own_line = self.only_blank_before(p);
        let mut commented = false;
        loop {
            while matches!(self.byte(p), Some(b' ' | b'\t' | b'\r')) {
                p += 1;
            }
            match self.byte(p) {
                Some(b'\n') => {
                    if own_line && !commented {
                        lines.clear();
                    }
                    p += 1;
                    own_line = true;
                    commented = false;
                }
                Some(b'#') => {
                    let (end, _) = self.line_bounds(p);
                    if own_line {
                        lines.push(self.slice(p, end));
                    } else {
                        lines.clear();
                    }
                    commented = true;
                    p = end;
                }
                _ => break,
            }
        }
        self.pos = p;
        lines
    }

    /// A comment on the rest of the current line, if there is one, together
    /// with any comment lines below it that continue it: those whose `#` is
    /// in the same column.
    fn trailing_comment(&mut self) -> Vec<&'s str> {
        let mut lines = Vec::new();
        let mut p = self.pos;
        while matches!(self.byte(p), Some(b' ' | b'\t')) {
            p += 1;
        }
        if self.byte(p) != Some(b'#') {
            return lines;
        }
        let mut line_start = p;
        while !self.is_line_start(line_start) {
            line_start -= 1;
        }
        let column = p - line_start;
        loop {
            let (end, next) = self.line_bounds(p);
            lines.push(self.slice(p, end));
            self.pos = end;
            p = next + column;
            let aligned = self.byte(p) == Some(b'#') && self.bytes[next..p].iter().all(|b| matches!(b, b' ' | b'\t'));
            if !aligned {
                return lines;
            }
        }
    }

    fn param(&mut self) -> PResult<Param> {
        let t = self.peek();
        let (name, kind) = match t.kind {
            Kind::Ident => {
                self.advance(t);
                (self.ident_of(t), ParamKind::Positional)
            }
            Kind::DashDash => {
                self.advance(t);
                let name = self.ident("an option name after `--`")?;
                let short = self.short_option()?;
                (name, ParamKind::Option { short })
            }
            _ => {
                let d = self.not_a_param(t);
                return Err(self.fail(d));
            }
        };
        let ty = match self.eat(Kind::Colon) {
            Some(_) => Some(self.type_expr()?),
            None => None,
        };
        let default = match self.eat(Kind::Eq) {
            Some(_) => Some(self.expr()?),
            None => None,
        };
        Ok(Param { doc: None, name, kind, ty, default, span: self.span(t.start, self.prev_end) })
    }

    /// The optional `-x` after an option's long name.
    fn short_option(&mut self) -> PResult<Option<Spanned<char>>> {
        let dash = self.peek();
        match dash.kind {
            Kind::Dash => {}
            Kind::Int(_) | Kind::Float(_) | Kind::Error(LexError::BadNumber) if self.text(dash).starts_with('-') => {
                let text = clip(self.text(dash));
                let d = Diagnostic::error(format!("short option `{text}` must be a single letter"))
                    .with_label(self.tspan(dash), "not a letter");
                return Err(self.fail(d));
            }
            _ => return Ok(None),
        }
        self.advance(dash);
        let letter = self.peek();
        if letter.kind != Kind::Ident {
            return Err(self.fail_unexpected("a letter after `-`"));
        }
        let text = clip(self.text(letter));
        let mut chars = text.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) if c.is_ascii_alphabetic() => {
                self.advance(letter);
                Ok(Some(Spanned::new(c, self.tspan(letter))))
            }
            (first, second) => {
                let label = if second.is_some() { "more than one character" } else { "not a letter" };
                let mut d = Diagnostic::error(format!("short option `-{text}` must be a single letter"))
                    .with_label(self.span(dash.start, letter.end), label);
                if let Some(c) = first.filter(|c| c.is_ascii_alphabetic()) {
                    d = d.with_help(format!("use `-{c}`"));
                }
                Err(self.fail(d))
            }
        }
    }

    /// The token where a parameter should start is not one.
    fn not_a_param(&self, t: Token) -> Diagnostic {
        let after = lex(self.src, t.end, self.limit, false);
        let named = after.kind == Kind::Ident && after.start == t.end;
        match t.kind {
            Kind::Dash if named => {
                let short = clip(self.slice(t.start, after.end));
                Diagnostic::error(format!("short option `{short}` has no long name"))
                    .with_label(self.span(t.start, after.end), "expected a `--name` before this")
                    .with_help(format!("a short form follows the long name, as in `--name {short}`"))
            }
            Kind::Plus | Kind::Error(LexError::Char('*')) => {
                let name = if named { clip(self.text(after)) } else { "name".into() };
                let d = if t.kind == Kind::Plus { self.unexpected("a parameter") } else { self.unexpected("") };
                d.with_help(format!("a parameter that takes several values has a list type: `{name}: [string]`"))
            }
            Kind::Error(LexError::Char('$')) => {
                self.unexpected("").with_help("every parameter is exported to the script already; remove the `$`")
            }
            _ => self.unexpected("a parameter or `)`"),
        }
    }

    /// A parameter is followed by something other than `,` or `)`.
    fn after_param_error(&self, param: &Param) -> Diagnostic {
        let t = self.peek();
        let is_option = matches!(param.kind, ParamKind::Option { .. });
        let d = self.unexpected("`,` or `)`");
        if self.runaway(t).is_some() {
            return d;
        }
        match t.kind {
            Kind::ColonEq => Diagnostic::error("expected `=`, found `:=`")
                .with_label(self.tspan(t), "a parameter default is written `=`")
                .with_help("replace `:=` with `=`"),
            Kind::Colon if param.default.is_some() && param.ty.is_none() => {
                d.with_help("the type comes before the default: `name: type = default`")
            }
            Kind::Colon => {
                let d = match self.delims.last() {
                    Some(open) => d.with_label(self.span(open.start, open.start + 1), "unclosed `(` opened here"),
                    None => d,
                };
                d.with_help("close the parameter list with `)` before the `:`")
            }
            Kind::Ident | Kind::DashDash => {
                let later_line = self.bytes.get(self.prev_end..t.start).is_some_and(|s| s.contains(&b'\n'));
                match self.delims.last() {
                    Some(open) if later_line => d
                        .with_label(self.span(open.start, open.start + 1), "parameter list opened here")
                        .with_help("separate parameters with `,` and close the list with `)`"),
                    _ => d.with_help("separate parameters with `,`"),
                }
            }
            Kind::Dash if is_option => d.with_help("the short form goes directly after the name: `--name -n: type`"),
            Kind::LBracket if param.ty.is_some() && param.default.is_none() => {
                d.with_help("a list type is written `[T]`, for example `[string]`")
            }
            Kind::Pipe => d.with_help("only string literals can be joined with `|`, as in `\"a\" | \"b\"`"),
            _ => d,
        }
    }

    /// A type, after the `:` of a parameter.
    pub(crate) fn type_expr(&mut self) -> PResult<TypeExpr> {
        self.enter()?;
        let ty = self.type_inner();
        self.nesting -= 1;
        ty
    }

    fn type_inner(&mut self) -> PResult<TypeExpr> {
        let t = self.peek();
        match t.kind {
            Kind::LBracket => {
                self.open(DelimKind::Bracket);
                let item = Box::new(self.type_expr()?);
                let close = self.close(Kind::RBracket, "`]`")?;
                Ok(TypeExpr { kind: TypeKind::List(item), span: self.span(t.start, close.end) })
            }
            Kind::DQuote | Kind::SQuote => self.enum_type(t),
            Kind::Ident => {
                self.advance(t);
                let kind = self.named_type(t)?;
                Ok(TypeExpr { kind, span: self.span(t.start, self.prev_end) })
            }
            _ => Err(self.fail_unexpected("a type")),
        }
    }

    /// `"a" | "b" | ...`
    fn enum_type(&mut self, t: Token) -> PResult<TypeExpr> {
        let mut values = vec![self.plain_string("a string", "an enum value")?];
        while self.eat(Kind::Pipe).is_some() {
            let next = self.peek();
            if !matches!(next.kind, Kind::DQuote | Kind::SQuote) {
                let mut d = self.unexpected("a string after `|`");
                if next.kind == Kind::Ident {
                    d = d.with_help(format!("enum values are string literals: `\"{}\"`", clip(self.text(next))));
                }
                return Err(self.fail(d));
            }
            values.push(self.plain_string("a string", "an enum value")?);
        }
        Ok(TypeExpr { kind: TypeKind::Enum(values), span: self.span(t.start, self.prev_end) })
    }

    fn named_type(&mut self, name: Token) -> PResult<TypeKind> {
        let word = self.text(name);
        let has_args = self.peek().kind == Kind::LParen;
        match word {
            "string" | "bool" | "secret" => {
                if has_args {
                    let paren = self.peek();
                    let d = Diagnostic::error(format!("type `{word}` takes no arguments"))
                        .with_label(self.tspan(paren), "unexpected `(`")
                        .with_help(format!("write just `{word}`"));
                    return Err(self.fail(d));
                }
                Ok(match word {
                    "string" => TypeKind::String,
                    "bool" => TypeKind::Bool,
                    _ => TypeKind::Secret,
                })
            }
            "int" => {
                let (min, max) = if has_args { self.range(word, int_bound)? } else { (None, None) };
                Ok(TypeKind::Int { min, max })
            }
            "float" => {
                let (min, max) = if has_args { self.range(word, float_bound)? } else { (None, None) };
                Ok(TypeKind::Float { min, max })
            }
            "path" => {
                if !has_args {
                    return Ok(TypeKind::Path(PathKind::Any));
                }
                self.open(DelimKind::Paren);
                let t = self.peek();
                let kind = match (t.kind, self.text(t)) {
                    (Kind::Ident, "exists") => PathKind::Exists,
                    (Kind::Ident, "file") => PathKind::File,
                    (Kind::Ident, "dir") => PathKind::Dir,
                    (Kind::Ident, other) => {
                        let mut d = Diagnostic::error(format!("unknown path requirement `{}`", clip(other)))
                            .with_label(self.tspan(t), "expected `exists`, `file` or `dir`");
                        if let Some(s) = closest(other, &["exists", "file", "dir"]) {
                            d = d.with_help(format!("did you mean `{s}`?"));
                        } else if other == "directory" || other == "folder" {
                            d = d.with_help("did you mean `dir`?");
                        }
                        return Err(self.fail(d));
                    }
                    _ => return Err(self.fail_unexpected("`exists`, `file` or `dir`")),
                };
                self.advance(t);
                self.close(Kind::RParen, "`)`")?;
                Ok(TypeKind::Path(kind))
            }
            "choices" => {
                if !has_args {
                    let d = self
                        .unexpected("`(` after `choices`")
                        .with_help("`choices` takes the expression that lists the values: `choices(expr)`");
                    return Err(self.fail(d));
                }
                self.open(DelimKind::Paren);
                let source = self.expr()?;
                self.close(Kind::RParen, "`)`")?;
                Ok(TypeKind::Choices(Box::new(source)))
            }
            _ => {
                let d = self.unknown_type(name);
                Err(self.fail(d))
            }
        }
    }

    fn unknown_type(&self, name: Token) -> Diagnostic {
        let word = &*clip(self.text(name));
        let lower = word.to_ascii_lowercase();
        let d = Diagnostic::error(format!("unknown type `{word}`")).with_label(self.tspan(name), "not a type");
        let next = self.peek();
        if next.kind == Kind::Pipe {
            return d.with_help(format!("enum values are string literals: `\"{word}\" | ...`"));
        }
        if matches!(lower.as_str(), "list" | "array" | "vec" | "strings") {
            return d.with_help("a list type is written `[T]`, for example `[string]`");
        }
        if matches!(lower.as_str(), "enum" | "choice" | "oneof" | "one-of") {
            return d.with_help("an enum is written `\"a\" | \"b\"`; computed values use `choices(expr)`");
        }
        if let Some((_, real)) = TYPE_ALIASES.iter().find(|(alias, _)| *alias == lower) {
            return d.with_help(format!("did you mean `{real}`?"));
        }
        match closest(word, &TYPE_NAMES) {
            Some(real) => d.with_help(format!("did you mean `{real}`?")),
            None => d.with_help(
                "the types are `string`, `int`, `float`, `bool`, `path`, `secret`, `choices(expr)`, \
                 `[T]` and `\"a\" | \"b\"`",
            ),
        }
    }

    /// `(min..max)` after `int` or `float`; either bound may be omitted.
    fn range<T>(
        &mut self,
        ty: &str,
        bound: fn(&mut Parser<'s>) -> PResult<Option<T>>,
    ) -> PResult<(Option<T>, Option<T>)> {
        self.open(DelimKind::Paren);
        let min = bound(self)?;
        let dots = self.peek();
        if dots.kind != Kind::DotDot {
            let example = if ty == "int" { "int(1..16)" } else { "float(0.0..1.0)" };
            let mut d = self.unexpected("`..`");
            if d.help.is_none() {
                d = d.with_help(format!("a range is written `min..max` with either bound optional, as in `{example}`"));
            }
            return Err(self.fail(d));
        }
        self.advance(dots);
        let max = bound(self)?;
        if min.is_none() && max.is_none() {
            let d = Diagnostic::error("range has no bounds")
                .with_label(self.tspan(dots), "expected a number on at least one side")
                .with_help(format!("write just `{ty}` for an unbounded value"));
            return Err(self.fail(d));
        }
        self.close(Kind::RParen, "`)`")?;
        Ok((min, max))
    }
}

fn int_bound(p: &mut Parser<'_>) -> PResult<Option<i64>> {
    let t = p.peek();
    match t.kind {
        Kind::Int(v) => {
            p.advance(t);
            Ok(Some(v))
        }
        Kind::Float(_) => {
            let d = Diagnostic::error("bounds of `int` must be whole numbers")
                .with_label(p.tspan(t), "not an integer")
                .with_help("use `float` for a fractional range");
            Err(p.fail(d))
        }
        _ => Ok(None),
    }
}

fn float_bound(p: &mut Parser<'_>) -> PResult<Option<f64>> {
    let t = p.peek();
    match t.kind {
        Kind::Float(v) => {
            p.advance(t);
            Ok(Some(v))
        }
        Kind::Int(v) => {
            p.advance(t);
            Ok(Some(v as f64))
        }
        _ => Ok(None),
    }
}
