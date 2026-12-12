//! Abstract syntax tree of a jigfile.
//!
//! Produced by `jig-syntax`, consumed by `jig-engine`. The tree is purely
//! syntactic: names are unresolved and nothing is type-checked. Use
//! [`SourceMap::text`](crate::SourceMap::text) with a node's span to recover
//! its source text (for example to show a default expression in help).

use crate::span::{FileId, Span, Spanned};
use crate::types::PathKind;

pub type Ident = Spanned<String>;

#[derive(Clone, Debug, PartialEq)]
pub struct File {
    pub file: FileId,
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Setting(Setting),
    Variable(Variable),
    Alias(Alias),
    Module(ModuleDecl),
    Import(Import),
    Recipe(Recipe),
}

/// `set name` (value `None`, meaning true) or `set name := expr`.
#[derive(Clone, Debug, PartialEq)]
pub struct Setting {
    pub name: Ident,
    pub value: Option<Expr>,
    pub span: Span,
}

/// `name := expr` or `export name := expr`.
#[derive(Clone, Debug, PartialEq)]
pub struct Variable {
    pub doc: Option<String>,
    pub export: bool,
    pub name: Ident,
    pub value: Expr,
    pub span: Span,
}

/// `alias name := target`.
#[derive(Clone, Debug, PartialEq)]
pub struct Alias {
    pub attributes: Vec<Attribute>,
    pub name: Ident,
    pub target: Ident,
    pub span: Span,
}

/// `mod name` or `mod name "path"`.
#[derive(Clone, Debug, PartialEq)]
pub struct ModuleDecl {
    pub doc: Option<String>,
    pub attributes: Vec<Attribute>,
    pub name: Ident,
    pub path: Option<Spanned<String>>,
    pub span: Span,
}

/// `import "path"`.
#[derive(Clone, Debug, PartialEq)]
pub struct Import {
    pub path: Spanned<String>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Recipe {
    /// Doc comment lines joined with `\n`, without the leading `# `.
    pub doc: Option<String>,
    pub attributes: Vec<Attribute>,
    pub name: Ident,
    pub params: Vec<Param>,
    pub deps: Vec<Dependency>,
    pub body: Body,
    /// The header: from the name to the colon ending the signature.
    pub span: Span,
}

/// `[name]` or `[name(arg, ...)]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Attribute {
    pub name: Ident,
    pub args: Vec<Expr>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub doc: Option<String>,
    /// Without leading dashes.
    pub name: Ident,
    pub kind: ParamKind,
    pub ty: Option<TypeExpr>,
    pub default: Option<Expr>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ParamKind {
    /// `name`
    Positional,
    /// `--name` or `--name -n`
    Option { short: Option<Spanned<char>> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct TypeExpr {
    pub kind: TypeKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TypeKind {
    String,
    /// `int` or `int(min..max)`; bounds are inclusive and either may be omitted.
    Int {
        min: Option<i64>,
        max: Option<i64>,
    },
    Float {
        min: Option<f64>,
        max: Option<f64>,
    },
    Bool,
    /// `path`, `path(exists)`, `path(file)` or `path(dir)`.
    Path(PathKind),
    Secret,
    /// `"a" | "b" | "c"`
    Enum(Vec<Spanned<String>>),
    /// `choices(expr)`
    Choices(Box<Expr>),
    /// `[T]`
    List(Box<TypeExpr>),
}

/// `name`, `mod::name`, or `(name args...)`.
#[derive(Clone, Debug, PartialEq)]
pub struct Dependency {
    /// Path segments; the last is the recipe name.
    pub target: Vec<Ident>,
    pub args: Vec<DepArg>,
    pub span: Span,
}

/// One argument in a parenthesised dependency.
///
/// The parser cannot know whether `--name` takes a value, so it only attaches
/// one when written `--name=expr`. Otherwise the engine pairs an option that
/// needs a value with the following [`DepArg::Value`].
#[derive(Clone, Debug, PartialEq)]
pub enum DepArg {
    Value(Expr),
    Option { name: Ident, value: Option<Expr>, span: Span },
}

/// The indented script of a recipe, with common indentation removed.
#[derive(Clone, Debug, PartialEq)]
pub struct Body {
    pub fragments: Vec<Fragment>,
    /// Empty span at the end of the header when there is no body.
    pub span: Span,
}

impl Body {
    pub fn is_empty(&self) -> bool {
        self.fragments.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Fragment {
    /// Literal script text; may contain newlines.
    Text(Spanned<String>),
    Interpolation(Interpolation),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Interpolation {
    pub kind: InterpKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum InterpKind {
    /// `{{expr}}`: shell-quoted when needed.
    Quoted(Expr),
    /// `{{{expr}}}`: inserted verbatim.
    Raw(Expr),
    /// `{{--name}}`: forwards an option of the current recipe.
    Forward(Ident),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ExprKind {
    /// A string literal. Single-quoted strings are one `Lit` part.
    Str(Vec<StrPart>),
    Int(i64),
    Float(f64),
    Bool(bool),
    List(Vec<Expr>),
    /// A variable or parameter reference.
    Var(String),
    Call {
        name: Ident,
        args: Vec<Expr>,
    },
    /// `` `command` ``; the command text may contain interpolations.
    Backtick(Vec<StrPart>),
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    /// `if cond { then } else { otherwise }`; `else if` nests in `otherwise`.
    If {
        cond: Box<Expr>,
        then: Box<Expr>,
        otherwise: Box<Expr>,
    },
    Paren(Box<Expr>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum StrPart {
    Lit(String),
    Interp(Expr),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryOp {
    /// `!`
    Not,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinaryOp {
    /// `+`: numeric addition, list concatenation, otherwise string concatenation.
    Add,
    /// `/`: path join.
    Join,
    /// `==`
    Eq,
    /// `!=`
    Ne,
    /// `&&`
    And,
    /// `||`
    Or,
}
