//! The "equivalent command" shown for a run, shell quoting and secret
//! redaction. `assets/app.js` implements the same rules for the live preview.

use jig_model::schema::RecipeSchema;
use jig_model::{Type, Value};
use std::collections::BTreeMap;

/// Shown in place of every secret value.
pub(crate) const REDACTED: &str = "••••";

/// Quote one shell word as in DESIGN.md 1.7: safe text is left alone,
/// anything else is single-quoted with `'` written as `'\''`.
pub(crate) fn quote(word: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c);
    if !word.is_empty() && word.chars().all(safe) {
        return word.to_string();
    }
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// The value with every secret replaced by [`REDACTED`].
pub(crate) fn redact_value(ty: &Type, value: &Value) -> Value {
    if !ty.is_secret() {
        return value.clone();
    }
    match value {
        Value::List(items) => Value::List(items.iter().map(|_| Value::Str(REDACTED.into())).collect()),
        _ => Value::Str(REDACTED.into()),
    }
}

/// `args` with secret values redacted. Unknown names are dropped.
pub(crate) fn redact_args(recipe: &RecipeSchema, args: &BTreeMap<String, Value>) -> BTreeMap<String, Value> {
    args.iter().filter_map(|(k, v)| recipe.param(k).map(|p| (k.clone(), redact_value(&p.ty, v)))).collect()
}

/// Shell words for one value: list items become separate words; secrets
/// are redacted (and deliberately not quoted, so they read as a placeholder).
fn words(ty: &Type, value: &Value) -> Vec<String> {
    let one = |v: &Value| if ty.is_secret() { REDACTED.to_string() } else { quote(&v.to_string()) };
    match value {
        Value::List(items) => items.iter().map(one).collect(),
        other => vec![one(other)],
    }
}

/// The CLI command equivalent to running `recipe` with `args`, e.g.
/// `jig db migrate --env staging --dry-run`. Secrets are redacted.
pub(crate) fn command_line(recipe: &RecipeSchema, args: &BTreeMap<String, Value>) -> String {
    let mut head: Vec<String> = vec!["jig".into()];
    head.extend(recipe.path.iter().map(|s| quote(s)));

    // Positionals are positional: a supplied one after an omitted one needs
    // the omitted one's default spelled out.
    let positionals: Vec<_> = recipe.positionals().collect();
    let last_supplied = positionals.iter().rposition(|p| args.contains_key(&p.name));
    let mut pos_words = Vec::new();
    for p in positionals.iter().take(last_supplied.map_or(0, |i| i + 1)) {
        match args.get(&p.name).or_else(|| p.default.as_ref().and_then(|d| d.value.as_ref())) {
            Some(v) => pos_words.extend(words(&p.ty, v)),
            None => pos_words.push(format!("<{}>", p.name)),
        }
    }

    let mut opt_words = Vec::new();
    for p in recipe.options() {
        let Some(v) = args.get(&p.name) else { continue };
        let flag = format!("--{}", p.name);
        match (&p.ty, v) {
            (Type::Bool, Value::Bool(true)) => opt_words.push(flag),
            (Type::Bool, Value::Bool(false)) if p.negatable => opt_words.push(format!("--no-{}", p.name)),
            (Type::Bool, _) => {}
            (ty, v) => {
                for w in words(ty, v) {
                    opt_words.push(flag.clone());
                    opt_words.push(w);
                }
            }
        }
    }

    // A positional that looks like an option must come after `--`.
    if pos_words.iter().any(|w| w.starts_with('-')) {
        head.extend(opt_words);
        head.push("--".into());
        head.extend(pos_words);
    } else {
        head.extend(pos_words);
        head.extend(opt_words);
    }
    head.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use jig_model::schema::{DefaultSchema, ParamKind, ParamSchema, SourceLocation};

    fn param(name: &str, positional: bool, ty: Type) -> ParamSchema {
        ParamSchema {
            name: name.into(),
            kind: if positional { ParamKind::Positional } else { ParamKind::Option { short: None } },
            ty,
            required: false,
            default: None,
            doc: None,
            negatable: false,
            env_name: name.replace('-', "_"),
        }
    }

    fn recipe(params: Vec<ParamSchema>) -> RecipeSchema {
        RecipeSchema {
            name: "migrate".into(),
            path: vec!["db".into(), "migrate".into()],
            doc: None,
            group: None,
            private: false,
            aliases: vec![],
            hidden_aliases: Vec::new(),
            params,
            examples: vec![],
            dependencies: vec![],
            confirm: false,
            source: SourceLocation { file: "db.jig".into(), line: 1 },
        }
    }

    #[test]
    fn quoting() {
        assert_eq!(quote("abc-1.2/x@y%z+=:,"), "abc-1.2/x@y%z+=:,");
        assert_eq!(quote(""), "''");
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("it's"), r"'it'\''s'");
        assert_eq!(quote("$HOME"), "'$HOME'");
    }

    #[test]
    fn builds_command() {
        let mut target = param("target", true, Type::String);
        target.default = Some(DefaultSchema { source: "\"latest\"".into(), value: Some("latest".into()), env: None });
        let mut color = param("color", false, Type::Bool);
        color.negatable = true;
        let r = recipe(vec![
            target,
            param("files", true, Type::List { item: Box::new(Type::String) }),
            param("env", false, Type::Enum { values: vec!["dev".into(), "staging".into()] }),
            param("dry-run", false, Type::Bool),
            param("color", false, Type::Bool),
            param("tag", false, Type::List { item: Box::new(Type::String) }),
            param("token", false, Type::Secret),
        ]);
        let mut r2 = r.clone();
        r2.params[4] = color;
        let args: BTreeMap<String, Value> = [
            ("env".to_string(), Value::from("staging")),
            ("dry-run".to_string(), Value::Bool(true)),
            ("tag".to_string(), Value::List(vec!["a b".into(), "c".into()])),
            ("token".to_string(), Value::from("hunter2")),
        ]
        .into();
        assert_eq!(command_line(&r, &args), "jig db migrate --env staging --dry-run --tag 'a b' --tag c --token ••••");

        let mut args2 = BTreeMap::new();
        args2.insert("files".to_string(), Value::List(vec!["x y".into()]));
        args2.insert("color".to_string(), Value::Bool(false));
        assert_eq!(command_line(&r2, &args2), "jig db migrate latest 'x y' --no-color");

        let mut args3 = BTreeMap::new();
        args3.insert("target".to_string(), Value::from("-1"));
        assert_eq!(command_line(&r, &args3), "jig db migrate -- -1");
    }

    #[test]
    fn redacts() {
        let r = recipe(vec![
            param("token", false, Type::Secret),
            param("keys", false, Type::List { item: Box::new(Type::Secret) }),
            param("env", false, Type::String),
        ]);
        let args: BTreeMap<String, Value> = [
            ("token".to_string(), Value::from("hunter2")),
            ("keys".to_string(), Value::List(vec!["k1".into(), "k2".into()])),
            ("env".to_string(), Value::from("prod")),
        ]
        .into();
        let red = redact_args(&r, &args);
        assert_eq!(red["token"], Value::from(REDACTED));
        assert_eq!(red["keys"], Value::List(vec![REDACTED.into(), REDACTED.into()]));
        assert_eq!(red["env"], Value::from("prod"));
        assert!(!command_line(&r, &args).contains("hunter2"));
    }
}
