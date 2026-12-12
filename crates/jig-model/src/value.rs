//! Runtime values.

use serde::{Deserialize, Serialize};
use std::fmt;

/// A runtime value. Serialises to plain JSON (`true`, `4`, `"x"`, `["a", "b"]`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    List(Vec<Value>),
}

impl Value {
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Bool(_) => "bool",
            Value::Int(_) => "int",
            Value::Float(_) => "float",
            Value::Str(_) => "string",
            Value::List(_) => "list",
        }
    }

    /// Short prose description for error messages, e.g. "a string".
    pub fn describe(&self) -> &'static str {
        match self {
            Value::Bool(_) => "a boolean",
            Value::Int(_) => "an integer",
            Value::Float(_) => "a number",
            Value::Str(_) => "a string",
            Value::List(_) => "a list",
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[Value]> {
        match self {
            Value::List(items) => Some(items),
            _ => None,
        }
    }

    /// True for `false`, `""` and `[]`: the values `{{--name}}` forwards as nothing.
    pub fn is_unset(&self) -> bool {
        match self {
            Value::Bool(b) => !*b,
            Value::Str(s) => s.is_empty(),
            Value::List(items) => items.is_empty(),
            Value::Int(_) | Value::Float(_) => false,
        }
    }

    /// The form exported to a recipe's environment: like `Display`, but list
    /// items are separated by newlines.
    pub fn to_env(&self) -> String {
        match self {
            Value::List(items) => items.iter().map(|v| v.to_string()).collect::<Vec<_>>().join("\n"),
            other => other.to_string(),
        }
    }
}

/// Plain text form: no quoting; list items are separated by single spaces.
impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Bool(b) => write!(f, "{b}"),
            Value::Int(i) => write!(f, "{i}"),
            Value::Float(x) => write!(f, "{x}"),
            Value::Str(s) => f.write_str(s),
            Value::List(items) => {
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" ")?;
                    }
                    write!(f, "{item}")?;
                }
                Ok(())
            }
        }
    }
}

impl From<&str> for Value {
    fn from(s: &str) -> Self {
        Value::Str(s.to_string())
    }
}

impl From<String> for Value {
    fn from(s: String) -> Self {
        Value::Str(s)
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Self {
        Value::Bool(b)
    }
}

impl From<i64> for Value {
    fn from(i: i64) -> Self {
        Value::Int(i)
    }
}

impl From<f64> for Value {
    fn from(x: f64) -> Self {
        Value::Float(x)
    }
}

impl From<Vec<Value>> for Value {
    fn from(items: Vec<Value>) -> Self {
        Value::List(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_round_trip() {
        let v: Value = serde_json::from_str(r#"[true, 4, 4.5, "x", ["a"]]"#).unwrap();
        assert_eq!(
            v,
            Value::List(vec![
                Value::Bool(true),
                Value::Int(4),
                Value::Float(4.5),
                Value::Str("x".into()),
                Value::List(vec![Value::Str("a".into())]),
            ])
        );
        assert_eq!(serde_json::to_string(&v).unwrap(), r#"[true,4,4.5,"x",["a"]]"#);
    }

    #[test]
    fn display_and_env() {
        let v = Value::List(vec!["a b".into(), Value::Int(2)]);
        assert_eq!(v.to_string(), "a b 2");
        assert_eq!(v.to_env(), "a b\n2");
        assert!(Value::Str(String::new()).is_unset());
        assert!(!Value::Int(0).is_unset());
    }
}
