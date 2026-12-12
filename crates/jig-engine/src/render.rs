//! Rendering a recipe body to script text (DESIGN.md 1.4 and 1.7).
//!
//! An interpolated value never becomes part of the script. It is passed to
//! the script in an environment variable of its own, and what is written
//! where the interpolation stands is a reference to that variable, in the
//! form its place calls for. Whatever a value holds, the script that the
//! shell parses is the one the author wrote.

use crate::eval::{EvalError, Scope, eval, secret_error};
use crate::shell::{self, Family};
use crate::shlex::{self, Context, Number, Piece, Unsafe, WordFlags};
use jig_model::ast::{Body, Expr, ExprKind, Fragment, InterpKind, StrPart};
use jig_model::{ScriptValue, Span, Value};
use std::collections::{HashMap, HashSet};

/// What the name of every variable that carries an interpolated value
/// starts with. Parameters and exported variables may not use it.
pub(crate) const VARIABLE_PREFIX: &str = "__jig_";

/// Where each interpolation of a script stands: how to refer to a value
/// there, or why it cannot be done.
pub(crate) enum Place {
    Reference(Context),
    /// The shell evaluates what stands here as a number: only a value
    /// that is an integer by its type may be referred to, written as
    /// `number` says. For anything else it is a refusal for `reason`.
    Integer {
        reason: Unsafe,
        number: Number,
    },
    Refuse(Unsafe),
    /// The script is not for a POSIX shell.
    Foreign(Option<String>),
}

impl Place {
    /// The refusal as an error at `span`; `what` is the interpolation as
    /// written. `integer` says whether it is an integer by its type, or
    /// `None` that it is not something that could be (`{{--name}}`).
    pub(crate) fn refusal(&self, what: &str, span: Span, integer: Option<bool>) -> Option<EvalError> {
        let (message, help) = match self {
            Place::Reference(_) => return None,
            Place::Integer { .. } if integer == Some(true) => return None,
            Place::Integer { reason, .. } => shell::unsafe_place(what, *reason, integer.is_some()),
            Place::Refuse(problem) => shell::unsafe_place(what, *problem, false),
            Place::Foreign(program) => shell::other_interpreter(what, program),
        };
        Some(EvalError { help: Some(help), label: "cannot be used here", ..EvalError::new(message, span) })
    }
}

/// The error for an interpolation that has no place to stand in, when
/// nothing more specific is known. (Loading reports the specific problem.)
pub(crate) fn unusable() -> EvalError {
    EvalError {
        message: "an interpolation cannot be used where it is".to_string(),
        span: None,
        help: None,
        not_const: false,
        cycle: false,
        too_deep: false,
        label: "",
    }
}

/// The place of every hole in a script for `family`, given as its pieces.
pub(crate) fn places(family: &Family, pieces: &[Piece<'_>]) -> Vec<Place> {
    match family {
        Family::Posix { .. } => shlex::examine(pieces)
            .into_iter()
            .map(|hole| match (hole.place, hole.number) {
                (Ok(context), _) => Place::Reference(context),
                (Err(reason), Some(number)) => Place::Integer { reason, number },
                (Err(problem), None) => Place::Refuse(problem),
            })
            .collect(),
        Family::Other(program) => {
            pieces.iter().filter(|p| matches!(p, Piece::Hole)).map(|_| Place::Foreign(program.clone())).collect()
        }
    }
}

/// A body as pieces for the lexer: every interpolation is a hole.
pub(crate) fn body_pieces(body: &Body) -> Vec<Piece<'_>> {
    body.fragments
        .iter()
        .map(|fragment| match fragment {
            Fragment::Text(text) => Piece::Text(&text.node),
            Fragment::Interpolation(_) => Piece::Hole,
        })
        .collect()
}

/// The place of every interpolation in `body`, in order, when it is run
/// with the module's `shell` (or its own `#!` line).
pub(crate) fn body_places(body: &Body, shell: &[String]) -> Vec<Place> {
    places(&shell::body_family(body, shell), &body_pieces(body))
}

/// The place of every interpolation in a backtick command run by `shell`.
pub(crate) fn backtick_places(parts: &[StrPart], shell: &[String]) -> Vec<Place> {
    let pieces: Vec<Piece<'_>> = parts
        .iter()
        .map(|part| match part {
            StrPart::Lit(text) => Piece::Text(text),
            StrPart::Interp(_) => Piece::Hole,
        })
        .collect();
    places(&shell::command_family(shell.iter().map(String::as_str)), &pieces)
}

/// The problem with `{{--name}}` in the place `context`, if it is not a
/// place for separate words. `what` is the interpolation as written.
pub(crate) fn forward_refusal(what: &str, context: Context) -> Option<(String, String)> {
    match context {
        Context::Word(flags) if !flags.assignment => None,
        _ => Some(shell::forward_place(what, context)),
    }
}

// ---- variables -------------------------------------------------------------

/// The variables of one script: which names are taken, and what each holds.
#[derive(Default)]
pub(crate) struct Variables<'a> {
    /// The base of the names for each identifier that has been interpolated.
    named: HashMap<&'a str, String>,
    /// Every base handed out. The names made from a base are
    /// `__jig_<base>` and, for the items of a list, `__jig_<base>_<n>`.
    bases: HashSet<String>,
    /// For every base that ends in `_<digits>`, what stands before that:
    /// a base that the items of a list could collide with.
    stems: HashSet<String>,
    /// How many bases are numbers.
    numbered: usize,
    defined: HashSet<String>,
    values: Vec<ScriptValue>,
    spans: Vec<Span>,
}

/// What comes before a final `_<digits>` in `base`, if it ends that way.
fn stem(base: &str) -> Option<&str> {
    let digits = base.len() - base.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    if digits == 0 {
        return None;
    }
    base[..base.len() - digits].strip_suffix('_').filter(|stem| !stem.is_empty())
}

impl<'a> Variables<'a> {
    /// The base for an interpolation: named after the identifier it
    /// consists of, and numbered when it is any other expression or when
    /// the name is taken by another identifier (`dry-run` and `dry_run`,
    /// or `tag_1` beside the items of `tag`).
    fn base(&mut self, identifier: Option<&'a str>) -> String {
        if let Some(name) = identifier {
            if let Some(base) = self.named.get(name) {
                return base.clone();
            }
            let mangled = name.replace('-', "_");
            let taken = self.bases.contains(&mangled)
                || self.stems.contains(&mangled)
                || stem(&mangled).is_some_and(|stem| self.bases.contains(stem));
            let base = if taken { self.number() } else { mangled };
            self.claim(&base);
            self.named.insert(name, base.clone());
            return base;
        }
        let base = self.number();
        self.claim(&base);
        base
    }

    /// The next number. No identifier starts with a digit, so a number
    /// collides with nothing.
    fn number(&mut self) -> String {
        self.numbered += 1;
        self.numbered.to_string()
    }

    fn claim(&mut self, base: &str) {
        if let Some(stem) = stem(base) {
            self.stems.insert(stem.to_string());
        }
        self.bases.insert(base.to_string());
    }

    /// Make sure the variable `name` exists, holding `value`, and return
    /// its name. `span` is the interpolation that needs it.
    fn define(&mut self, name: String, value: String, span: Span) -> Result<String, EvalError> {
        if !self.defined.contains(&name) {
            if value.contains('\0') {
                return Err(EvalError::new(
                    "the value contains a NUL character, which cannot be passed to a script".to_string(),
                    span,
                ));
            }
            self.defined.insert(name.clone());
            self.values.push(ScriptValue { name: name.clone(), value });
            self.spans.push(span);
        }
        Ok(name)
    }

    /// The variable that holds all of a value.
    fn whole(&mut self, base: &str, value: &Value, span: Span) -> Result<String, EvalError> {
        self.define(format!("{VARIABLE_PREFIX}{base}"), joined(value), span)
    }

    /// The variable that holds item `index` (from 1) of a list.
    fn item(&mut self, base: &str, index: usize, text: String, span: Span) -> Result<String, EvalError> {
        self.define(format!("{VARIABLE_PREFIX}{base}_{index}"), text, span)
    }

    /// The variables that were defined, in order of first use, and for
    /// each the interpolation that first used it.
    pub(crate) fn finish(self) -> (Vec<ScriptValue>, Vec<Span>) {
        (self.values, self.spans)
    }
}

/// The text of every scalar in `value`, lists flattened.
fn scalars(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::List(items) => items.iter().for_each(|item| scalars(item, out)),
        scalar => out.push(scalar.to_string()),
    }
}

/// The text of a value where it is not split into words: the items of a
/// list are separated by single spaces.
fn joined(value: &Value) -> String {
    let mut items = Vec::new();
    scalars(value, &mut items);
    items.join(" ")
}

/// A reference that is one word, whatever the variable holds.
fn word(name: &str) -> String {
    format!("\"${{{name}}}\"")
}

/// Where the hole touches other text, nothing at all would let that text
/// close up into something else, so an empty word is written out.
fn or_empty_word(rendered: String, flags: WordFlags) -> String {
    if rendered.is_empty() && flags.glued { "''".to_string() } else { rendered }
}

/// What to write for `{{expr}}` in the place `context`, where `expr` has
/// the value `value`: a reference to a variable that holds it.
pub(crate) fn reference<'a>(
    variables: &mut Variables<'a>,
    expr: &'a Expr,
    value: &Value,
    context: Context,
    span: Span,
) -> Result<String, EvalError> {
    let identifier = match &expr.kind {
        ExprKind::Var(name) => Some(name.as_str()),
        _ => None,
    };
    // Every interpolation takes its base, whatever its value turns out to
    // be, so that the names in a script do not depend on the values.
    let base = variables.base(identifier);
    Ok(match context {
        // One word per item; no word at all for an empty list.
        Context::Word(flags) if matches!(value, Value::List(_)) && !flags.assignment => {
            let mut items = Vec::new();
            scalars(value, &mut items);
            let mut words = Vec::with_capacity(items.len());
            for (index, item) in items.into_iter().enumerate() {
                words.push(word(&variables.item(&base, index + 1, item, span)?));
            }
            or_empty_word(words.join(" "), flags)
        }
        Context::Word(_) | Context::Comment => word(&variables.whole(&base, value, span)?),
        Context::DoubleQuoted => format!("${{{}}}", variables.whole(&base, value, span)?),
        // The quotes are closed, and opened again after the reference.
        Context::SingleQuoted => format!("'{}'", word(&variables.whole(&base, value, span)?)),
    })
}

/// The text of `value` if it is an integer, as a shell reads one: digits,
/// with a `-` before them for a negative number, and nothing else.
pub(crate) fn integer_text(value: &Value) -> Option<String> {
    let Value::Int(number) = value else { return None };
    let text = number.to_string();
    let digits = text.strip_prefix('-').unwrap_or(&text);
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then_some(text)
}

/// What to write for `{{expr}}` in a place where the shell evaluates what
/// stands there as a number. Loading the project has made sure that `expr`
/// is an integer by its type; all the same, nothing but an integer is
/// passed on from here.
pub(crate) fn integer_reference<'a>(
    variables: &mut Variables<'a>,
    expr: &'a Expr,
    value: &Value,
    number: Number,
    span: Span,
) -> Result<String, EvalError> {
    let Some(text) = integer_text(value) else {
        return Err(EvalError::new(
            format!(
                "internal error: jig took this interpolation for an integer, and its value is {}; the script \
                 was not run",
                value.describe()
            ),
            span,
        ));
    };
    let identifier = match &expr.kind {
        ExprKind::Var(name) => Some(name.as_str()),
        _ => None,
    };
    let base = variables.base(identifier);
    let name = variables.define(format!("{VARIABLE_PREFIX}{base}"), text, span)?;
    Ok(match number {
        Number::Name => name,
        Number::Reference => format!("${{{name}}}"),
        Number::Word => word(&name),
    })
}

/// The words `{{--name}}` expands to for an option holding `value`.
/// `negatable` says the option is a flag that accepts `--no-name`.
pub(crate) fn forward<'a>(
    variables: &mut Variables<'a>,
    name: &'a str,
    value: &Value,
    negatable: bool,
    flags: WordFlags,
    span: Span,
) -> Result<String, EvalError> {
    let base = variables.base(Some(name));
    let rendered = match value {
        Value::Bool(true) => format!("--{name}"),
        // Only an explicit negation turns off a flag that may default to true.
        Value::Bool(false) if negatable => format!("--no-{name}"),
        Value::Bool(false) => String::new(),
        Value::Str(text) if text.is_empty() => String::new(),
        Value::List(_) => {
            let mut items = Vec::new();
            scalars(value, &mut items);
            let mut words = Vec::with_capacity(items.len());
            for (index, item) in items.into_iter().enumerate() {
                words.push(format!("--{name} {}", word(&variables.item(&base, index + 1, item, span)?)));
            }
            words.join(" ")
        }
        scalar => format!("--{name} {}", word(&variables.whole(&base, scalar, span)?)),
    };
    Ok(or_empty_word(rendered, flags))
}

// ---- bodies ----------------------------------------------------------------

/// A body as the script that will run.
pub(crate) struct Rendered {
    pub script: String,
    /// The variables the script reads its interpolated values from, in
    /// order of first use.
    pub values: Vec<ScriptValue>,
    /// For each of `values`, the interpolation that first used it.
    pub spans: Vec<Span>,
}

/// Render body fragments to the script that will run.
pub(crate) fn render_body(body: &Body, scope: &Scope<'_>) -> Result<Rendered, EvalError> {
    let mut places = body_places(body, scope.module.shell).into_iter();
    let mut variables = Variables::default();
    let mut script = String::new();
    for fragment in &body.fragments {
        let interpolation = match fragment {
            Fragment::Text(text) => {
                script.push_str(&text.node);
                continue;
            }
            Fragment::Interpolation(interpolation) => interpolation,
        };
        let place = places.next().unwrap_or(Place::Refuse(Unsafe::Unclear("the end of the script")));
        match &interpolation.kind {
            // Verbatim: the place does not matter.
            InterpKind::Raw(expr) => script.push_str(&eval(expr, scope)?.to_string()),
            InterpKind::Quoted(expr) => match place {
                Place::Reference(context) => {
                    let value = eval(expr, scope)?;
                    script.push_str(&reference(&mut variables, expr, &value, context, interpolation.span)?);
                }
                Place::Integer { number, .. } => {
                    let value = eval(expr, scope)?;
                    script.push_str(&integer_reference(&mut variables, expr, &value, number, interpolation.span)?);
                }
                // Loading the project has already reported these.
                refused => {
                    return Err(refused.refusal("{{...}}", interpolation.span, Some(false)).unwrap_or_else(unusable));
                }
            },
            InterpKind::Forward(name) => {
                let what = format!("{{{{--{}}}}}", name.node);
                let flags = match place {
                    Place::Reference(context) => match (context, forward_refusal(&what, context)) {
                        (Context::Word(flags), None) => flags,
                        (_, Some((message, help))) => {
                            return Err(EvalError { help: Some(help), ..EvalError::new(message, name.span) });
                        }
                        (_, None) => return Err(unusable()),
                    },
                    refused => return Err(refused.refusal(&what, name.span, None).unwrap_or_else(unusable)),
                };
                let local = scope.local(&name.node).filter(|l| l.option).ok_or_else(|| {
                    EvalError::new(format!("`{what}` does not name an option of this recipe"), name.span)
                })?;
                if local.secret {
                    return Err(secret_error(&name.node, name.span));
                }
                let value = local
                    .value
                    .as_ref()
                    .ok_or_else(|| EvalError::new(format!("option `--{}` has no value", name.node), name.span))?;
                let words = forward(&mut variables, &name.node, value, local.negatable, flags, interpolation.span)?;
                script.push_str(&words);
            }
        }
    }
    let (values, spans) = variables.finish();
    Ok(Rendered { script, values, spans })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stems() {
        assert_eq!(stem("tag_1"), Some("tag"));
        assert_eq!(stem("tag_12"), Some("tag"));
        assert_eq!(stem("a_1_2"), Some("a_1"));
        assert_eq!(stem("tag"), None);
        assert_eq!(stem("tag1"), None);
        assert_eq!(stem("tag_"), None);
        assert_eq!(stem("_1"), None);
        assert_eq!(stem("1"), None);
        assert_eq!(stem(""), None);
    }

    #[test]
    fn bases() {
        let mut variables = Variables::default();
        assert_eq!(variables.base(Some("homelab")), "homelab");
        assert_eq!(variables.base(Some("dry-run")), "dry_run");
        assert_eq!(variables.base(None), "1");
        // The same identifier again: the same base.
        assert_eq!(variables.base(Some("dry-run")), "dry_run");
        assert_eq!(variables.base(Some("homelab")), "homelab");
        // Another identifier that would get the same name: a number.
        assert_eq!(variables.base(Some("dry_run")), "2");
        assert_eq!(variables.base(Some("dry_run")), "2");
        assert_eq!(variables.base(None), "3");
        // A name that the items of a list could take, either way round.
        assert_eq!(variables.base(Some("homelab_1")), "4");
        assert_eq!(variables.base(Some("tag_2")), "tag_2");
        assert_eq!(variables.base(Some("tag")), "5");
        assert_eq!(variables.base(Some("tag_22")), "tag_22");
        assert_eq!(variables.base(Some("tag_2_1")), "6");
        // Names that only look alike.
        assert_eq!(variables.base(Some("tag2")), "tag2");
        assert_eq!(variables.base(Some("_1")), "_1");
        assert_eq!(variables.base(Some("x_")), "x_");
    }
}
