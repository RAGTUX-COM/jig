//! Single-quoting text for a POSIX shell: the `quote()` function.
//!
//! Interpolations do not use this. A value never becomes part of a script
//! (see [`render`](crate::render)); `quote()` is for the author who builds
//! shell text on purpose, for `{{{...}}}` or for a command passed to
//! another program.

use jig_model::Value;

/// Single-quote `text` unconditionally, writing `'` as `'\''`.
pub(crate) fn quote_always(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('\'');
    for c in text.chars() {
        if c == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

/// The text of every scalar in `value`, lists flattened.
fn scalars(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::List(items) => items.iter().for_each(|item| scalars(item, out)),
        scalar => out.push(scalar.to_string()),
    }
}

/// Every scalar in `value` single-quoted, for the `quote()` function.
pub(crate) fn quote_value_always(value: &Value) -> String {
    let mut items = Vec::new();
    scalars(value, &mut items);
    items.iter().map(|item| quote_always(item)).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(items: &[&str]) -> Value {
        Value::List(items.iter().map(|s| Value::from(*s)).collect())
    }

    #[test]
    fn everything_is_quoted() {
        assert_eq!(quote_always("abc"), "'abc'");
        assert_eq!(quote_always(""), "''");
        assert_eq!(quote_always("a b"), "'a b'");
        assert_eq!(quote_always("$HOME `id` $(id) \"x\" \\ * ~ # ; | &"), "'$HOME `id` $(id) \"x\" \\ * ~ # ; | &'");
        assert_eq!(quote_always("line1\nline2"), "'line1\nline2'");
        assert_eq!(quote_always("héllo 日本語"), "'héllo 日本語'");
    }

    #[test]
    fn single_quotes_are_escaped() {
        assert_eq!(quote_always("it's"), r"'it'\''s'");
        assert_eq!(quote_always("'"), r"''\'''");
        assert_eq!(quote_always("''"), r"''\'''\'''");
        assert_eq!(quote_always("a'b'c"), r"'a'\''b'\''c'");
    }

    #[test]
    fn values() {
        assert_eq!(quote_value_always(&Value::from("x y")), "'x y'");
        assert_eq!(quote_value_always(&Value::Int(-5)), "'-5'");
        assert_eq!(quote_value_always(&Value::Bool(true)), "'true'");
        assert_eq!(quote_value_always(&list(&["a", "b c"])), "'a' 'b c'");
        assert_eq!(quote_value_always(&list(&[])), "");
        let nested = Value::List(vec![Value::from("a"), list(&["b", "c d"]), Value::Int(3)]);
        assert_eq!(quote_value_always(&nested), "'a' 'b' 'c d' '3'");
    }

    /// The quoted form must survive a real shell unchanged.
    #[test]
    fn round_trips_through_sh() {
        let nasty = [
            "",
            " ",
            "a b",
            "it's",
            "\"double\"",
            "$HOME ${x} $(id) `id`",
            "*.rs ? [a-z] {a,b}",
            "-rf",
            "--",
            "line1\nline2\n",
            "\ttab",
            "back\\slash\\",
            "semi;colon && || | & > < >> 2>&1",
            "héllo wörld 日本語 🎉",
            "'",
            "''''",
            "!history ~home #comment",
            "a=b c=d",
            "\u{1b}[31mred",
        ];
        for value in nasty {
            let script = format!("printf '%s' {}", quote_always(value));
            let Ok(out) = std::process::Command::new("sh").arg("-c").arg(&script).output() else {
                eprintln!("sh not available; skipping");
                return;
            };
            assert!(out.status.success(), "{script}");
            assert_eq!(String::from_utf8_lossy(&out.stdout), value, "{script}");
        }
        // A list arrives as separate words.
        let words = list(&["a b", "", "c'd", "*"]);
        let script = format!("for w in {}; do printf '[%s]' \"$w\"; done", quote_value_always(&words));
        let out = std::process::Command::new("sh").arg("-c").arg(&script).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "[a b][][c'd][*]");
    }
}
