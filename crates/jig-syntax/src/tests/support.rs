//! Helpers shared by the tests.

use crate::{Parsed, parse};
use jig_model::ast::*;
use jig_model::{Diagnostic, FileId, PathKind, Span};

pub(crate) const FILE: FileId = FileId(7);

pub(crate) fn text(src: &str, span: Span) -> &str {
    assert_eq!(span.file, FILE, "span is in the wrong file");
    &src[span.range()]
}

/// Renders a diagnostic compactly, for assertion messages.
pub(crate) fn render(src: &str, d: &Diagnostic) -> String {
    let mut out = format!("error: {}\n", d.message);
    for l in &d.labels {
        out.push_str(&format!("  [{}..{}] {:?}: {}\n", l.span.start, l.span.end, text(src, l.span), l.message));
    }
    if let Some(h) = &d.help {
        out.push_str(&format!("  help: {h}\n"));
    }
    for n in &d.notes {
        out.push_str(&format!("  note: {n}\n"));
    }
    out
}

pub(crate) fn render_all(src: &str, parsed: &Parsed) -> String {
    parsed.diagnostics.iter().map(|d| render(src, d)).collect()
}

/// Parses source that must be free of errors.
pub(crate) fn ok(src: &str) -> Vec<Item> {
    let parsed = parse(FILE, src);
    assert!(parsed.diagnostics.is_empty(), "unexpected diagnostics for {src:?}:\n{}", render_all(src, &parsed));
    assert_eq!(parsed.file.file, FILE);
    check_spans(src, &parsed);
    parsed.file.items
}

/// Parses source that must be exactly one item.
pub(crate) fn one(src: &str) -> Item {
    let mut items = ok(src);
    assert_eq!(items.len(), 1, "expected one item in {src:?}, got {items:#?}");
    items.remove(0)
}

pub(crate) fn recipe(src: &str) -> Recipe {
    match one(src) {
        Item::Recipe(r) => r,
        other => panic!("expected a recipe, got {other:?}"),
    }
}

pub(crate) fn variable(src: &str) -> Variable {
    match one(src) {
        Item::Variable(v) => v,
        other => panic!("expected a variable, got {other:?}"),
    }
}

/// Parses `src` as the value of a variable.
pub(crate) fn expr(src: &str) -> Expr {
    variable(&format!("x := {src}\n")).value
}

/// The only parameter of the recipe `r(<src>):`.
pub(crate) fn param(src: &str) -> Param {
    let mut r = recipe(&format!("r({src}):\n"));
    assert_eq!(r.params.len(), 1, "expected one parameter in {src:?}");
    r.params.remove(0)
}

/// The type of the only parameter of `r(p: <src>):`, rendered by [`show_type`].
pub(crate) fn ty(src: &str) -> String {
    show_type(&param(&format!("p: {src}")).ty.expect("parameter has a type"))
}

/// Parses source that must produce exactly one diagnostic.
pub(crate) fn err(src: &str) -> Diagnostic {
    let parsed = parse(FILE, src);
    check_spans(src, &parsed);
    assert_eq!(
        parsed.diagnostics.len(),
        1,
        "expected exactly one diagnostic for {src:?}, got:\n{}",
        render_all(src, &parsed)
    );
    parsed.diagnostics.into_iter().next().unwrap()
}

/// Asserts that `src` produces exactly one diagnostic with this message,
/// primary span text and help.
#[track_caller]
pub(crate) fn check(src: &str, message: &str, primary: &str, help: Option<&str>) -> Diagnostic {
    let d = err(src);
    let rendered = render(src, &d);
    assert_eq!(d.message, message, "message for {src:?}:\n{rendered}");
    let span = d.primary_span().expect("diagnostic has a primary label");
    assert_eq!(text(src, span), primary, "primary span for {src:?}:\n{rendered}");
    assert_eq!(d.help.as_deref(), help, "help for {src:?}:\n{rendered}");
    d
}

/// The source text of the label at `index`.
pub(crate) fn label<'a>(src: &'a str, d: &Diagnostic, index: usize) -> (&'a str, String) {
    let l = &d.labels[index];
    (text(src, l.span), l.message.clone())
}

// ---- compact renderings of tree shapes --------------------------------------

pub(crate) fn show(e: &Expr) -> String {
    let list = |items: &[Expr]| items.iter().map(show).collect::<Vec<_>>().join(", ");
    match &e.kind {
        ExprKind::Str(parts) => format!("\"{}\"", show_parts(parts)),
        ExprKind::Backtick(parts) => format!("`{}`", show_parts(parts)),
        ExprKind::Int(v) => v.to_string(),
        ExprKind::Float(v) => format!("{v:?}"),
        ExprKind::Bool(v) => v.to_string(),
        ExprKind::List(items) => format!("[{}]", list(items)),
        ExprKind::Var(name) => name.clone(),
        ExprKind::Call { name, args } => format!("{}({})", name.node, list(args)),
        ExprKind::Unary { op: UnaryOp::Not, expr } => format!("(! {})", show(expr)),
        ExprKind::Binary { op, lhs, rhs } => {
            let op = match op {
                BinaryOp::Add => "+",
                BinaryOp::Join => "/",
                BinaryOp::Eq => "==",
                BinaryOp::Ne => "!=",
                BinaryOp::And => "&&",
                BinaryOp::Or => "||",
            };
            format!("({op} {} {})", show(lhs), show(rhs))
        }
        ExprKind::If { cond, then, otherwise } => format!("(if {} {} {})", show(cond), show(then), show(otherwise)),
        ExprKind::Paren(inner) => format!("(paren {})", show(inner)),
    }
}

/// Literal text with line breaks and tabs escaped; interpolations as `<expr>`.
pub(crate) fn show_parts(parts: &[StrPart]) -> String {
    parts
        .iter()
        .map(|p| match p {
            StrPart::Lit(s) => s.replace('\n', "\\n").replace('\r', "\\r").replace('\t', "\\t"),
            StrPart::Interp(e) => format!("<{}>", show(e)),
        })
        .collect()
}

pub(crate) fn show_type(t: &TypeExpr) -> String {
    let bound = |b: &Option<String>| b.clone().unwrap_or_default();
    match &t.kind {
        TypeKind::String => "string".to_string(),
        TypeKind::Bool => "bool".to_string(),
        TypeKind::Secret => "secret".to_string(),
        TypeKind::Int { min: None, max: None } => "int".to_string(),
        TypeKind::Int { min, max } => {
            format!("int({}..{})", bound(&min.map(|v| v.to_string())), bound(&max.map(|v| v.to_string())))
        }
        TypeKind::Float { min: None, max: None } => "float".to_string(),
        TypeKind::Float { min, max } => {
            format!("float({}..{})", bound(&min.map(|v| format!("{v:?}"))), bound(&max.map(|v| format!("{v:?}"))))
        }
        TypeKind::Path(PathKind::Any) => "path".to_string(),
        TypeKind::Path(kind) => format!("path({})", format!("{kind:?}").to_lowercase()),
        TypeKind::Enum(values) => values.iter().map(|v| format!("{:?}", v.node)).collect::<Vec<_>>().join(" | "),
        TypeKind::Choices(source) => format!("choices({})", show(source)),
        TypeKind::List(item) => format!("[{}]", show_type(item)),
    }
}

/// The body as text, with interpolations rendered as `<expr>`, `<raw expr>` or `<--name>`.
pub(crate) fn show_body(body: &Body) -> String {
    body.fragments
        .iter()
        .map(|f| match f {
            Fragment::Text(t) => t.node.clone(),
            Fragment::Interpolation(i) => match &i.kind {
                InterpKind::Quoted(e) => format!("<{}>", show(e)),
                InterpKind::Raw(e) => format!("<raw {}>", show(e)),
                InterpKind::Forward(name) => format!("<--{}>", name.node),
            },
        })
        .collect()
}

/// One dependency as `target(args)`, with `mod::name` paths and `--name[=value]` options.
pub(crate) fn show_dep(dep: &Dependency) -> String {
    let target = dep.target.iter().map(|t| t.node.as_str()).collect::<Vec<_>>().join("::");
    let args: Vec<String> = dep
        .args
        .iter()
        .map(|a| match a {
            DepArg::Value(e) => show(e),
            DepArg::Option { name, value: None, .. } => format!("--{}", name.node),
            DepArg::Option { name, value: Some(v), .. } => format!("--{}={}", name.node, show(v)),
        })
        .collect();
    if args.is_empty() { target } else { format!("{target}({})", args.join(" ")) }
}

// ---- span invariants -----------------------------------------------------------

/// Checks every span in the result: inside the source, on character
/// boundaries, in the right file, and (for names) covering exactly the name.
pub(crate) fn check_spans(src: &str, parsed: &Parsed) {
    let c = Spans { src };
    for d in &parsed.diagnostics {
        assert!(!d.labels.is_empty(), "diagnostic without a label: {}", d.message);
        for l in &d.labels {
            c.span(l.span);
        }
    }
    for item in &parsed.file.items {
        c.item(item);
    }
}

struct Spans<'a> {
    src: &'a str,
}

impl Spans<'_> {
    fn span(&self, s: Span) {
        assert_eq!(s.file, FILE);
        assert!(s.start <= s.end, "span {s:?} is reversed");
        assert!(s.end as usize <= self.src.len(), "span {s:?} is out of bounds");
        assert!(self.src.is_char_boundary(s.start as usize) && self.src.is_char_boundary(s.end as usize));
    }

    fn within(&self, inner: Span, outer: Span) {
        self.span(inner);
        assert!(outer.start <= inner.start && inner.end <= outer.end, "{inner:?} is not within {outer:?}");
    }

    fn ident(&self, i: &Ident) {
        self.span(i.span);
        assert_eq!(&self.src[i.span.range()], i.node, "identifier span does not cover its name");
    }

    fn item(&self, item: &Item) {
        match item {
            Item::Setting(s) => {
                self.span(s.span);
                self.ident(&s.name);
                s.value.iter().for_each(|v| self.expr(v));
            }
            Item::Variable(v) => {
                self.span(v.span);
                self.ident(&v.name);
                self.within(v.value.span, v.span);
                self.expr(&v.value);
            }
            Item::Alias(a) => {
                self.span(a.span);
                self.ident(&a.name);
                self.ident(&a.target);
                a.attributes.iter().for_each(|x| self.attribute(x));
            }
            Item::Module(m) => {
                self.span(m.span);
                self.ident(&m.name);
                m.path.iter().for_each(|p| self.within(p.span, m.span));
                m.attributes.iter().for_each(|x| self.attribute(x));
            }
            Item::Import(i) => {
                self.span(i.span);
                self.within(i.path.span, i.span);
            }
            Item::Recipe(r) => {
                self.span(r.span);
                self.ident(&r.name);
                assert!(self.src[r.span.range()].starts_with(&r.name.node));
                assert!(self.src[r.span.range()].ends_with(':'));
                r.attributes.iter().for_each(|x| self.attribute(x));
                for p in &r.params {
                    self.within(p.span, r.span);
                    self.within(p.name.span, p.span);
                    self.ident(&p.name);
                    if let ParamKind::Option { short: Some(short) } = &p.kind {
                        self.within(short.span, p.span);
                        assert_eq!(self.src[short.span.range()], short.node.to_string());
                    }
                    p.ty.iter().for_each(|t| self.ty(t, p.span));
                    p.default.iter().for_each(|d| {
                        self.within(d.span, p.span);
                        self.expr(d)
                    });
                }
                for d in &r.deps {
                    self.span(d.span);
                    assert!(!d.target.is_empty());
                    d.target.iter().for_each(|t| {
                        self.within(t.span, d.span);
                        self.ident(t)
                    });
                    for a in &d.args {
                        match a {
                            DepArg::Value(e) => {
                                self.within(e.span, d.span);
                                self.expr(e)
                            }
                            DepArg::Option { name, value, span } => {
                                self.within(*span, d.span);
                                self.ident(name);
                                value.iter().for_each(|v| {
                                    self.within(v.span, *span);
                                    self.expr(v)
                                });
                            }
                        }
                    }
                }
                self.span(r.body.span);
                assert_eq!(r.body.fragments.is_empty(), r.body.span.is_empty());
                let mut at = r.body.span.start;
                let mut last_was_text = false;
                for f in &r.body.fragments {
                    let (span, is_text) = match f {
                        Fragment::Text(t) => {
                            assert!(!t.node.is_empty(), "empty text fragment");
                            (t.span, true)
                        }
                        Fragment::Interpolation(i) => {
                            match &i.kind {
                                InterpKind::Quoted(e) | InterpKind::Raw(e) => {
                                    self.within(e.span, i.span);
                                    self.expr(e)
                                }
                                InterpKind::Forward(name) => {
                                    self.within(name.span, i.span);
                                    self.ident(name)
                                }
                            }
                            assert!(
                                self.src[i.span.range()].starts_with("{{") && self.src[i.span.range()].ends_with("}}")
                            );
                            (i.span, false)
                        }
                    };
                    self.within(span, r.body.span);
                    assert_eq!(span.start, at, "body fragments are not contiguous");
                    assert!(!(is_text && last_was_text), "adjacent text fragments were not merged");
                    at = span.end;
                    last_was_text = is_text;
                }
                assert_eq!(at, r.body.span.end);
            }
        }
    }

    fn attribute(&self, a: &Attribute) {
        self.span(a.span);
        self.within(a.name.span, a.span);
        self.ident(&a.name);
        a.args.iter().for_each(|e| {
            self.within(e.span, a.span);
            self.expr(e)
        });
    }

    fn ty(&self, t: &TypeExpr, outer: Span) {
        self.within(t.span, outer);
        match &t.kind {
            TypeKind::Enum(values) => values.iter().for_each(|v| self.within(v.span, t.span)),
            TypeKind::Choices(e) => {
                self.within(e.span, t.span);
                self.expr(e)
            }
            TypeKind::List(item) => self.ty(item, t.span),
            _ => {}
        }
    }

    fn expr(&self, e: &Expr) {
        self.span(e.span);
        let child = |c: &Expr| {
            self.within(c.span, e.span);
            self.expr(c)
        };
        match &e.kind {
            ExprKind::Str(parts) | ExprKind::Backtick(parts) => {
                assert!(!parts.is_empty(), "string with no parts");
                let lits = parts.iter().filter(|p| matches!(p, StrPart::Lit(_))).count();
                if lits == parts.len() {
                    assert_eq!(parts.len(), 1, "literal parts were not merged");
                }
                for p in parts {
                    match p {
                        StrPart::Lit(s) => assert!(!s.is_empty() || parts.len() == 1, "empty literal part"),
                        StrPart::Interp(inner) => child(inner),
                    }
                }
            }
            ExprKind::List(items) => items.iter().for_each(child),
            ExprKind::Call { name, args } => {
                self.within(name.span, e.span);
                self.ident(name);
                args.iter().for_each(child)
            }
            ExprKind::Unary { expr, .. } | ExprKind::Paren(expr) => child(expr),
            ExprKind::Binary { lhs, rhs, .. } => {
                child(lhs);
                child(rhs)
            }
            ExprKind::If { cond, then, otherwise } => {
                child(cond);
                child(then);
                child(otherwise)
            }
            ExprKind::Var(name) => assert_eq!(&self.src[e.span.range()], name),
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) => {}
        }
    }
}
