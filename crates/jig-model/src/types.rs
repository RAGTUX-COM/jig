//! Parameter types and pure (no I/O) value validation.

use crate::value::Value;
use serde::{Deserialize, Serialize};
use std::fmt;

/// What a `path` parameter requires of the filesystem. Checked by the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PathKind {
    /// Any path, existing or not.
    #[default]
    Any,
    /// Must exist.
    Exists,
    /// Must be an existing file.
    File,
    /// Must be an existing directory.
    Dir,
}

/// The resolved type of a parameter.
///
/// [`Type::parse`] and [`Type::check`] are pure. Two checks need the outside
/// world and are done by the engine at run time: `Path` existence and
/// `Choices` membership.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Type {
    String,
    /// Bounds are inclusive.
    Int {
        min: Option<i64>,
        max: Option<i64>,
    },
    /// Bounds are inclusive.
    Float {
        min: Option<f64>,
        max: Option<f64>,
    },
    Bool,
    Path {
        must: PathKind,
    },
    /// A string that is never echoed, logged or interpolated.
    Secret,
    /// One of a fixed set of strings.
    Enum {
        values: Vec<String>,
    },
    /// One of the lines printed by a command. `source` is the expression text.
    Choices {
        source: String,
    },
    List {
        item: Box<Type>,
    },
}

impl Type {
    pub fn is_bool(&self) -> bool {
        matches!(self, Type::Bool)
    }

    pub fn is_list(&self) -> bool {
        matches!(self, Type::List { .. })
    }

    pub fn is_secret(&self) -> bool {
        matches!(self.item(), Type::Secret)
    }

    /// The element type of a list, or the type itself.
    pub fn item(&self) -> &Type {
        match self {
            Type::List { item } => item,
            other => other,
        }
    }

    /// Upper-case placeholder for usage lines, e.g. `INT` or `PATH`.
    pub fn value_name(&self) -> &'static str {
        match self.item() {
            Type::String => "STRING",
            Type::Int { .. } => "INT",
            Type::Float { .. } => "FLOAT",
            Type::Bool => "BOOL",
            Type::Path { must: PathKind::File } => "FILE",
            Type::Path { must: PathKind::Dir } => "DIR",
            Type::Path { .. } => "PATH",
            Type::Secret => "SECRET",
            Type::Enum { .. } | Type::Choices { .. } => "VALUE",
            Type::List { .. } => "VALUE",
        }
    }

    /// Parse one command-line word. For a list type this parses one element.
    pub fn parse(&self, raw: &str) -> Result<Value, String> {
        match self {
            Type::String | Type::Path { .. } | Type::Secret | Type::Choices { .. } => Ok(Value::Str(raw.to_string())),
            Type::Int { min, max } => {
                let n: i64 = raw.trim().parse().map_err(|_| format!("expected an integer, got `{raw}`"))?;
                check_range(n, *min, *max)?;
                Ok(Value::Int(n))
            }
            Type::Float { min, max } => {
                let x: f64 = raw.trim().parse().map_err(|_| format!("expected a number, got `{raw}`"))?;
                if !x.is_finite() {
                    return Err(format!("expected a finite number, got `{raw}`"));
                }
                check_range(x, *min, *max)?;
                Ok(Value::Float(x))
            }
            Type::Bool => match raw {
                "true" => Ok(Value::Bool(true)),
                "false" => Ok(Value::Bool(false)),
                _ => Err(format!("expected `true` or `false`, got `{raw}`")),
            },
            Type::Enum { values } => {
                if values.iter().any(|v| v == raw) {
                    Ok(Value::Str(raw.to_string()))
                } else {
                    Err(format!("expected one of {}, got `{raw}`", values.join(", ")))
                }
            }
            Type::List { item } => item.parse(raw),
        }
    }

    /// Validate an already-typed value (from a default expression or from
    /// JSON) and coerce it to this type's canonical representation.
    pub fn check(&self, value: &Value) -> Result<Value, String> {
        match (self, value) {
            (Type::List { item }, Value::List(items)) => {
                Ok(Value::List(items.iter().map(|v| item.check(v)).collect::<Result<_, _>>()?))
            }
            (Type::List { .. }, other) => Err(format!("expected a list, got {}", other.describe())),
            (_, Value::List(_)) => Err(format!("expected {}, got a list", self.describe())),
            (Type::Int { min, max }, Value::Int(n)) => {
                check_range(*n, *min, *max)?;
                Ok(Value::Int(*n))
            }
            (Type::Int { min, max }, Value::Float(x)) if x.fract() == 0.0 && x.abs() < 9.0e15 => {
                check_range(*x as i64, *min, *max)?;
                Ok(Value::Int(*x as i64))
            }
            (Type::Float { min, max }, Value::Float(x)) => {
                check_range(*x, *min, *max)?;
                Ok(Value::Float(*x))
            }
            (Type::Float { min, max }, Value::Int(n)) => {
                check_range(*n as f64, *min, *max)?;
                Ok(Value::Float(*n as f64))
            }
            (Type::Bool, Value::Bool(b)) => Ok(Value::Bool(*b)),
            (_, Value::Str(s)) => self.parse(s),
            // Scalars coerce to their text form for string-like types.
            (Type::String | Type::Path { .. } | Type::Secret | Type::Choices { .. } | Type::Enum { .. }, other) => {
                self.parse(&other.to_string())
            }
            (_, other) => Err(format!("expected {}, got {}", self.describe(), other.describe())),
        }
    }

    /// Short prose description for error messages, e.g. "an integer".
    pub fn describe(&self) -> &'static str {
        match self {
            Type::String => "a string",
            Type::Int { .. } => "an integer",
            Type::Float { .. } => "a number",
            Type::Bool => "`true` or `false`",
            Type::Path { .. } => "a path",
            Type::Secret => "a secret",
            Type::Enum { .. } | Type::Choices { .. } => "one of the allowed values",
            Type::List { .. } => "a list",
        }
    }
}

// `Debug` rather than `Display` so that floats keep their decimal point (`0.0`).
fn check_range<T: PartialOrd + fmt::Debug + Copy>(n: T, min: Option<T>, max: Option<T>) -> Result<(), String> {
    let below = min.is_some_and(|m| n < m);
    let above = max.is_some_and(|m| n > m);
    if !below && !above {
        return Ok(());
    }
    Err(match (min, max) {
        (Some(lo), Some(hi)) => format!("{n:?} is not between {lo:?} and {hi:?}"),
        (Some(lo), None) => format!("{n:?} is less than the minimum {lo:?}"),
        (None, Some(hi)) => format!("{n:?} is greater than the maximum {hi:?}"),
        (None, None) => unreachable!(),
    })
}

/// The type as written in a jigfile, e.g. `int(1..16)` or `"a" | "b"`.
impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn range<T: fmt::Debug>(
            f: &mut fmt::Formatter<'_>,
            name: &str,
            min: &Option<T>,
            max: &Option<T>,
        ) -> fmt::Result {
            f.write_str(name)?;
            if min.is_none() && max.is_none() {
                return Ok(());
            }
            f.write_str("(")?;
            if let Some(m) = min {
                write!(f, "{m:?}")?;
            }
            f.write_str("..")?;
            if let Some(m) = max {
                write!(f, "{m:?}")?;
            }
            f.write_str(")")
        }
        match self {
            Type::String => f.write_str("string"),
            Type::Int { min, max } => range(f, "int", min, max),
            Type::Float { min, max } => range(f, "float", min, max),
            Type::Bool => f.write_str("bool"),
            Type::Path { must: PathKind::Any } => f.write_str("path"),
            Type::Path { must: PathKind::Exists } => f.write_str("path(exists)"),
            Type::Path { must: PathKind::File } => f.write_str("path(file)"),
            Type::Path { must: PathKind::Dir } => f.write_str("path(dir)"),
            Type::Secret => f.write_str("secret"),
            Type::Enum { values } => {
                for (i, v) in values.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" | ")?;
                    }
                    write!(f, "\"{v}\"")?;
                }
                Ok(())
            }
            Type::Choices { source } => write!(f, "choices({source})"),
            Type::List { item } => write!(f, "[{item}]"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn int(min: Option<i64>, max: Option<i64>) -> Type {
        Type::Int { min, max }
    }

    #[test]
    fn parse_scalars() {
        assert_eq!(int(None, None).parse("42"), Ok(Value::Int(42)));
        assert!(int(None, None).parse("4x").is_err());
        assert_eq!(int(Some(1), Some(16)).parse("17").unwrap_err(), "17 is not between 1 and 16");
        assert_eq!(int(Some(1), None).parse("0").unwrap_err(), "0 is less than the minimum 1");
        assert_eq!(Type::Bool.parse("true"), Ok(Value::Bool(true)));
        assert!(Type::Bool.parse("yes").is_err());
        let e = Type::Enum { values: vec!["dev".into(), "prod".into()] };
        assert_eq!(e.parse("dev"), Ok(Value::Str("dev".into())));
        assert_eq!(e.parse("qa").unwrap_err(), "expected one of dev, prod, got `qa`");
        assert!(Type::Float { min: None, max: None }.parse("NaN").is_err());
    }

    #[test]
    fn check_coerces() {
        assert_eq!(Type::String.check(&Value::Int(5)), Ok(Value::Str("5".into())));
        assert_eq!(int(None, None).check(&Value::Str("5".into())), Ok(Value::Int(5)));
        assert_eq!(int(None, None).check(&Value::Float(5.0)), Ok(Value::Int(5)));
        assert!(int(None, None).check(&Value::Float(5.5)).is_err());
        assert_eq!(Type::Float { min: None, max: None }.check(&Value::Int(2)), Ok(Value::Float(2.0)));
        assert!(Type::Bool.check(&Value::Int(1)).is_err());
        let list = Type::List { item: Box::new(int(Some(0), None)) };
        assert_eq!(
            list.check(&Value::List(vec![Value::Int(1), Value::Str("2".into())])),
            Ok(Value::List(vec![Value::Int(1), Value::Int(2)]))
        );
        assert!(list.check(&Value::Int(1)).is_err());
        assert!(Type::String.check(&Value::List(vec![])).is_err());
    }

    #[test]
    fn display_matches_source_syntax() {
        assert_eq!(int(Some(1), Some(16)).to_string(), "int(1..16)");
        assert_eq!(int(Some(1), None).to_string(), "int(1..)");
        assert_eq!(Type::Enum { values: vec!["a".into(), "b".into()] }.to_string(), "\"a\" | \"b\"");
        assert_eq!(Type::List { item: Box::new(Type::Path { must: PathKind::File }) }.to_string(), "[path(file)]");
    }

    #[test]
    fn json_shape() {
        let t = Type::List { item: Box::new(int(Some(1), None)) };
        assert_eq!(serde_json::to_string(&t).unwrap(), r#"{"kind":"list","item":{"kind":"int","min":1,"max":null}}"#);
        assert_eq!(serde_json::to_string(&Type::String).unwrap(), r#"{"kind":"string"}"#);
    }
}
