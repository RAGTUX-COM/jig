//! Top-level items: settings, variables, aliases, modules, imports and
//! recipe headers, with their attributes and dependencies.

use crate::lexer::{Kind, LexError, Token, lex};
use crate::parser::{DelimKind, PResult, Parser, clip, doc_text};
use crate::suggest::closest;
use jig_model::ast::{
    Alias, Attribute, DepArg, Dependency, Ident, Import, Item, ModuleDecl, Recipe, Setting, Variable,
};
use jig_model::{Diagnostic, Span};

const KEYWORDS: [&str; 5] = ["set", "mod", "import", "alias", "export"];

impl<'s> Parser<'s> {
    /// Parses one item. `self.pos` is at the start of a line in column one.
    pub(crate) fn item(&mut self, doc_lines: Vec<&'s str>) -> PResult<Item> {
        let mut doc = doc_text(&doc_lines);
        let mut attributes = Vec::new();
        let mut attr_span: Option<Span> = None;
        while self.peek().kind == Kind::LBracket {
            let group = match self.attribute_group(&mut attributes) {
                Ok(group) => group,
                Err(reported) => {
                    // What the attributes were for is part of the broken item.
                    self.skip_attached_item = true;
                    return Err(reported);
                }
            };
            attr_span = Some(attr_span.map_or(group, |s| s.to(group)));
            let t = self.peek();
            if t.kind == Kind::Newline {
                self.pos = t.end;
                // A comment between the attributes and the item documents the
                // item only when there is no comment above the attributes.
                let between = self.lines_before_item()?;
                if doc_lines.is_empty() {
                    doc = doc_text(&between);
                }
            }
        }

        let first = self.peek();
        if first.kind != Kind::Ident {
            let what = if attributes.is_empty() { "an item" } else { "a recipe, `mod` or `alias` after the attribute" };
            let mut d = self.unexpected(what);
            if attributes.is_empty() && first.kind == Kind::Error(LexError::Char('@')) {
                d = d.with_help("jig does not echo the lines of a recipe; remove the `@`");
            }
            return Err(self.fail(d));
        }
        self.advance(first);
        let word = self.text(first);
        let next = self.peek();
        let is_string = matches!(next.kind, Kind::DQuote | Kind::SQuote);

        let no_attributes = |p: &mut Parser<'s>, what: &str| -> PResult<()> {
            match attr_span {
                None => Ok(()),
                Some(span) => Err(p.fail(
                    Diagnostic::error(format!("{what} cannot have attributes"))
                        .with_label(span, "not allowed here")
                        .with_help("attributes apply to recipes, `mod` and `alias`"),
                )),
            }
        };

        match (word, next.kind) {
            ("set", Kind::Ident) => {
                no_attributes(self, "a setting")?;
                self.setting(first)
            }
            ("mod", Kind::Ident) => self.module(doc, attributes, first),
            ("alias", Kind::Ident) => self.alias(attributes, first),
            ("export", Kind::Ident) => {
                no_attributes(self, "a variable")?;
                let name = self.ident("a variable name")?;
                self.variable(doc, true, first.start, name)
            }
            ("import", _) if is_string => {
                no_attributes(self, "an import")?;
                let path = self.plain_string("a path string", "an import path")?;
                let span = self.span(first.start, self.prev_end);
                self.end_of_line("end of line")?;
                Ok(Item::Import(Import { path, span }))
            }
            ("import", Kind::Ident) => {
                let d = self
                    .unexpected("a path string after `import`")
                    .with_help(format!("quote the path: `import \"{}\"`", clip(self.text(next))));
                Err(self.fail(d))
            }
            ("mod", _) if is_string => {
                let d = self
                    .unexpected("a module name after `mod`")
                    .with_help("name the module and then give its path: `mod name \"path\"`");
                Err(self.fail(d))
            }
            (_, Kind::ColonEq) => {
                no_attributes(self, "a variable")?;
                self.variable(doc, false, first.start, self.ident_of(first))
            }
            (_, Kind::LParen | Kind::Colon) => self.recipe(doc, attributes, first),
            (_, Kind::Eq) => Err(self.fail(self.assignment_error(next))),
            (_, Kind::Newline | Kind::Eof) if KEYWORDS.contains(&word) => {
                let (what, example) = match word {
                    "set" => ("a setting name", "set name := value"),
                    "mod" => ("a module name", "mod name"),
                    "import" => ("a path string", "import \"path\""),
                    "alias" => ("an alias name", "alias name := recipe"),
                    _ => ("a variable name", "export name := value"),
                };
                let d = self.unexpected(&format!("{what} after `{word}`")).with_help(format!("write `{example}`"));
                Err(self.fail(d))
            }
            _ => Err(self.fail(self.after_name_error(first, next))),
        }
    }

    /// Skips blank and comment lines between an attribute line and what it
    /// applies to, returning the run of comment lines directly above the
    /// next item line.
    fn lines_before_item(&mut self) -> PResult<Vec<&'s str>> {
        let mut comments = Vec::new();
        while self.pos < self.src.len() {
            let line = self.pos;
            let (content_end, next) = self.line_bounds(line);
            let text = self.slice(line, content_end);
            let content = text.trim_start_matches([' ', '\t']);
            let indent = text.len() - content.len();
            if content.is_empty() {
                comments.clear();
            } else if content.starts_with('#') {
                if indent == 0 {
                    comments.push(text);
                } else {
                    comments.clear();
                }
            } else if indent > 0 {
                let d = self.unexpected_indentation(line, indent);
                return Err(self.fail(d));
            } else {
                break;
            }
            self.pos = next;
        }
        Ok(comments)
    }

    /// `[name]`, `[name(args)]`, `[a, b(args)]`. Returns the span of the brackets.
    fn attribute_group(&mut self, out: &mut Vec<Attribute>) -> PResult<Span> {
        let open = self.open(DelimKind::Bracket);
        loop {
            let name = self.ident("an attribute name")?;
            let mut span = name.span;
            let mut args = Vec::new();
            match self.peek().kind {
                Kind::LParen => {
                    self.open(DelimKind::Paren);
                    while self.peek().kind != Kind::RParen {
                        args.push(self.expr()?);
                        if self.eat(Kind::Comma).is_none() {
                            break;
                        }
                    }
                    let close = self.close(Kind::RParen, "`,` or `)`")?;
                    span = span.to(self.tspan(close));
                }
                Kind::Colon | Kind::Eq | Kind::ColonEq | Kind::DQuote | Kind::SQuote => {
                    let d = self
                        .unexpected("`(`, `,` or `]`")
                        .with_help(format!("attribute arguments go in parentheses: `[{}(\"...\")]`", name.node));
                    return Err(self.fail(d));
                }
                _ => {}
            }
            out.push(Attribute { name, args, span });
            if self.eat(Kind::Comma).is_none() || self.peek().kind == Kind::RBracket {
                break;
            }
        }
        let close = self.close(Kind::RBracket, "`,` or `]`")?;
        Ok(self.span(open.start, close.end))
    }

    fn setting(&mut self, keyword: Token) -> PResult<Item> {
        let name = self.ident("a setting name")?;
        let t = self.peek();
        let value = match t.kind {
            Kind::ColonEq => {
                self.advance(t);
                Some(self.expr()?)
            }
            Kind::Eq => return Err(self.fail(self.assignment_error(t))),
            _ => None,
        };
        let span = self.span(keyword.start, self.prev_end);
        self.end_of_line(if value.is_some() { "end of line" } else { "`:=` or end of line" })?;
        Ok(Item::Setting(Setting { name, value, span }))
    }

    fn variable(&mut self, doc: Option<String>, export: bool, start: usize, name: Ident) -> PResult<Item> {
        self.assign()?;
        let value = self.expr()?;
        let span = self.span(start, self.prev_end);
        self.end_of_line("end of line")?;
        Ok(Item::Variable(Variable { doc, export, name, value, span }))
    }

    fn alias(&mut self, attributes: Vec<Attribute>, keyword: Token) -> PResult<Item> {
        let name = self.ident("an alias name")?;
        self.assign()?;
        let target = self.ident("the name of a recipe")?;
        let span = self.span(keyword.start, self.prev_end);
        if self.peek().kind == Kind::ColonColon {
            let d = self.unexpected("end of line").with_help("an alias can only name a recipe in the same module");
            return Err(self.fail(d));
        }
        self.end_of_line("end of line")?;
        Ok(Item::Alias(Alias { attributes, name, target, span }))
    }

    fn module(&mut self, doc: Option<String>, attributes: Vec<Attribute>, keyword: Token) -> PResult<Item> {
        let name = self.ident("a module name")?;
        let path = match self.peek().kind {
            Kind::DQuote | Kind::SQuote => Some(self.plain_string("a path string", "a module path")?),
            _ => None,
        };
        let span = self.span(keyword.start, self.prev_end);
        self.end_of_line(if path.is_some() { "end of line" } else { "a path string or end of line" })?;
        Ok(Item::Module(ModuleDecl { doc, attributes, name, path, span }))
    }

    /// Consumes `:=`.
    fn assign(&mut self) -> PResult<()> {
        let t = self.peek();
        match t.kind {
            Kind::ColonEq => {
                self.advance(t);
                Ok(())
            }
            Kind::Eq => Err(self.fail(self.assignment_error(t))),
            _ => Err(self.fail_unexpected("`:=`")),
        }
    }

    fn assignment_error(&self, eq: Token) -> Diagnostic {
        Diagnostic::error("expected `:=`, found `=`")
            .with_label(self.tspan(eq), "assignment is written `:=`")
            .with_help("replace `=` with `:=`")
    }

    /// A name in column one followed by something that makes it neither a
    /// variable nor a recipe.
    fn after_name_error(&self, name: Token, next: Token) -> Diagnostic {
        let word = &*clip(self.text(name));
        let variadic = matches!(next.kind, Kind::Plus | Kind::Error(LexError::Char('*' | '$')));
        if (next.kind == Kind::Ident || variadic)
            && let Some(d) = self.just_style_params(name)
        {
            return d;
        }
        let d = self.unexpected(&format!("`:=`, `(` or `:` after `{word}`"));
        match next.kind {
            Kind::Ident => match word.to_ascii_lowercase().as_str() {
                "let" | "var" | "const" | "def" | "local" => {
                    d.with_help(format!("a variable needs no keyword: `{} := value`", clip(self.text(next))))
                }
                "module" | "modul" => d.with_help("did you mean `mod`?"),
                "include" | "use" | "source" => d.with_help("did you mean `import`?"),
                "setting" | "settings" => d.with_help("did you mean `set`?"),
                _ => match closest(word, &KEYWORDS) {
                    Some(keyword) => d.with_help(format!("did you mean `{keyword}`?")),
                    None => d,
                },
            },
            Kind::Newline | Kind::Eof => {
                let (_, next_line) = self.line_bounds(name.end);
                let indented = matches!(self.bytes.get(next_line), Some(b' ' | b'\t'))
                    && !self.slice(next_line, self.line_bounds(next_line).0).trim().is_empty();
                if indented { d.with_help(format!("to define a recipe, write `{word}:`")) } else { d }
            }
            _ => d,
        }
    }

    /// Detects `name a b:`, parameters written the way `just` does, and
    /// suggests the parenthesised form.
    fn just_style_params(&self, name: Token) -> Option<Diagnostic> {
        let mut tokens = Vec::new();
        let mut p = name.end;
        loop {
            let mut t = lex(self.src, p, self.limit, true);
            match t.kind {
                Kind::Colon => break,
                Kind::Ident | Kind::Plus | Kind::Eq | Kind::Int(_) | Kind::Float(_) => {}
                Kind::Error(LexError::Char('*' | '$')) => {}
                Kind::DQuote | Kind::SQuote | Kind::Backtick => {
                    // Find the closing quote on the same line.
                    let quote = self.bytes[t.start];
                    let (line_end, _) = self.line_bounds(t.start);
                    let close = self.bytes[t.end..line_end].iter().position(|b| *b == quote)?;
                    t.end += close + 1;
                }
                _ => return None,
            }
            tokens.push(t);
            p = t.end;
            if tokens.len() > 64 {
                return None;
            }
        }
        let (first, last) = (tokens.first()?, tokens.last()?);
        let recipe = self.text(name);
        let help = match self.rewrite_just_params(&tokens) {
            Some(params) if recipe.len() + params.len() <= 100 => format!("write `{recipe}({params}):`"),
            _ => format!("declare them as `{}(first, second):`", clip(recipe)),
        };
        Some(
            Diagnostic::error("recipe parameters must be in parentheses")
                .with_label(self.span(first.start, last.end), "parameters without parentheses")
                .with_help(help),
        )
    }

    /// Renders `just`-style parameter tokens in jig syntax, if they are simple enough.
    fn rewrite_just_params(&self, tokens: &[Token]) -> Option<String> {
        let mut out = String::new();
        let mut i = 0;
        while i < tokens.len() {
            let mut variadic = false;
            if matches!(tokens[i].kind, Kind::Plus | Kind::Error(LexError::Char('*'))) {
                variadic = true;
                i += 1;
            }
            if matches!(tokens.get(i)?.kind, Kind::Error(LexError::Char('$'))) {
                i += 1;
            }
            let name = *tokens.get(i)?;
            if name.kind != Kind::Ident {
                return None;
            }
            i += 1;
            if !out.is_empty() {
                out.push_str(", ");
            }
            out.push_str(self.text(name));
            if variadic {
                out.push_str(": [string]");
            }
            if tokens.get(i).is_some_and(|t| t.kind == Kind::Eq) {
                let value = tokens.get(i + 1)?;
                if matches!(value.kind, Kind::Eq | Kind::Plus | Kind::Error(_)) {
                    return None;
                }
                let text = self.text(*value);
                if variadic {
                    out.push_str(&format!(" = [{text}]"));
                } else {
                    out.push_str(&format!(" = {text}"));
                }
                i += 2;
            }
        }
        Some(out)
    }

    fn recipe(&mut self, doc: Option<String>, attributes: Vec<Attribute>, name: Token) -> PResult<Item> {
        let params = if self.peek().kind == Kind::LParen { self.params()? } else { Vec::new() };
        let colon = self.peek();
        if colon.kind != Kind::Colon {
            let d = self.missing_colon(name);
            return Err(self.fail(d));
        }
        self.advance(colon);
        let span = self.span(name.start, colon.end);

        let mut deps = Vec::new();
        loop {
            let t = self.peek();
            match t.kind {
                Kind::Newline | Kind::Eof => break,
                Kind::Ident | Kind::LParen => deps.push(self.dependency()?),
                _ => {
                    let mut d = self.unexpected("a dependency or end of line");
                    if t.kind == Kind::Comma {
                        d = d.with_help("dependencies are separated by spaces");
                    } else if t.kind == Kind::AndAnd {
                        d = d.with_help("every dependency runs before the recipe; list them without `&&`");
                    } else if d.help.is_none() {
                        d = d.with_help("the script of a recipe goes on the lines after the `:`, indented");
                    }
                    return Err(self.fail(d));
                }
            }
        }
        let header_end = self.prev_end;
        self.end_of_line("a dependency or end of line")?;
        let after_header = self.pos;
        let body = self.body(header_end)?;
        if body.is_empty() {
            self.bodyless = Some((self.text(name).to_string(), after_header));
        }
        Ok(Item::Recipe(Recipe { doc, attributes, name: self.ident_of(name), params, deps, body, span }))
    }

    fn missing_colon(&self, name: Token) -> Diagnostic {
        let recipe = clip(self.text(name));
        let t = self.peek();
        match t.kind {
            Kind::Newline | Kind::Eof => {
                let signature = self.slice(name.start, self.prev_end);
                let help = if signature.len() <= 40 && !signature.contains('\n') {
                    format!("write `{signature}:`")
                } else {
                    "add `:` after the closing `)`".to_string()
                };
                Diagnostic::error(format!("missing `:` after the signature of recipe `{recipe}`"))
                    .with_label(self.here(), "expected `:` here")
                    .with_help(help)
            }
            Kind::LBrace => self
                .unexpected("`:`")
                .with_help("the body of a recipe is the indented lines after `:`, not a `{ }` block"),
            Kind::Ident | Kind::LParen => {
                self.unexpected("`:`").with_help("dependencies come after the `:` that ends the signature")
            }
            Kind::Eq | Kind::ColonEq => self
                .unexpected("`:`")
                .with_help(format!("`{recipe}(...)` declares a recipe; a variable is written `{recipe} := value`")),
            _ => self.unexpected("`:`"),
        }
    }

    /// `name`, `mod::name` or `(name args...)`.
    fn dependency(&mut self) -> PResult<Dependency> {
        if self.peek().kind != Kind::LParen {
            let target = self.dependency_path()?;
            let span = self.span(target[0].span.start as usize, self.prev_end);
            return Ok(Dependency { target, args: Vec::new(), span });
        }
        let open = self.open(DelimKind::Paren);
        let target = self.dependency_path()?;
        let mut args = Vec::new();
        loop {
            let t = self.peek();
            match t.kind {
                Kind::RParen => break,
                Kind::DashDash => {
                    self.advance(t);
                    let name = self.ident("an option name after `--`")?;
                    let value = match self.eat(Kind::Eq) {
                        Some(_) => Some(self.dependency_value()?),
                        None => None,
                    };
                    args.push(DepArg::Option { name, value, span: self.span(t.start, self.prev_end) });
                }
                Kind::Ident
                | Kind::Int(_)
                | Kind::Float(_)
                | Kind::DQuote
                | Kind::SQuote
                | Kind::Backtick
                | Kind::LBracket
                | Kind::LParen
                | Kind::Bang => args.push(DepArg::Value(self.dependency_value()?)),
                _ => {
                    let mut d = self.unexpected("an argument or `)`");
                    if t.kind == Kind::Comma {
                        d = d.with_help("arguments are separated by spaces, as on the command line");
                    } else if t.kind == Kind::Dash {
                        d = d.with_help("pass options by their long name, as in `--name`");
                    }
                    return Err(self.fail(d));
                }
            }
        }
        let close = self.close(Kind::RParen, "an argument or `)`")?;
        Ok(Dependency { target, args, span: self.span(open.start, close.end) })
    }

    /// One juxtaposed argument: an expression in which `name (` is not a call.
    fn dependency_value(&mut self) -> PResult<jig_model::ast::Expr> {
        self.call_adjacent = true;
        let value = self.expr();
        self.call_adjacent = false;
        value
    }

    fn dependency_path(&mut self) -> PResult<Vec<Ident>> {
        let mut path = vec![self.ident("the name of a recipe")?];
        while self.eat(Kind::ColonColon).is_some() {
            path.push(self.ident("a name after `::`")?);
        }
        Ok(path)
    }
}
