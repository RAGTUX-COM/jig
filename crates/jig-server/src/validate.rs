//! Validation of a run request against the schema.
//!
//! The engine re-validates everything (and also checks path existence and
//! `choices` membership, which need I/O); this pass exists to reject bad
//! requests early and to give the form per-field messages.

use jig_model::schema::RecipeSchema;
use jig_model::{Schema, Value};
use std::collections::BTreeMap;

pub(crate) enum Invalid {
    /// No such recipe; the message names it.
    UnknownRecipe(String),
    /// Per-parameter messages, keyed by parameter name.
    Fields(BTreeMap<String, String>),
}

/// Check `args` (raw JSON values) for the recipe at `path`. On success
/// returns the recipe and the values coerced to their canonical types.
pub(crate) fn validate<'s>(
    schema: &'s Schema,
    path: &[String],
    args: &BTreeMap<String, serde_json::Value>,
) -> Result<(&'s RecipeSchema, BTreeMap<String, Value>), Invalid> {
    let Some(recipe) = schema.recipe(path) else {
        return Err(Invalid::UnknownRecipe(format!("unknown recipe `{}`", path.join(" "))));
    };
    let mut errors = BTreeMap::new();
    let mut values = BTreeMap::new();
    for (name, raw) in args {
        let Some(param) = recipe.param(name) else {
            errors.insert(name.clone(), format!("unknown parameter `{name}`"));
            continue;
        };
        let value: Value = match serde_json::from_value(raw.clone()) {
            Ok(v) => v,
            Err(_) => {
                errors.insert(name.clone(), format!("expected {}", param.ty.describe()));
                continue;
            }
        };
        match param.ty.check(&value) {
            Ok(Value::List(items)) if items.is_empty() && param.required => {
                errors.insert(name.clone(), "at least one value is required".into());
            }
            Ok(v) => {
                values.insert(name.clone(), v);
            }
            Err(e) => {
                errors.insert(name.clone(), e);
            }
        }
    }
    for p in &recipe.params {
        if p.required && !args.contains_key(&p.name) {
            let msg = if p.ty.is_list() { "at least one value is required" } else { "a value is required" };
            errors.insert(p.name.clone(), msg.into());
        }
    }
    if errors.is_empty() { Ok((recipe, values)) } else { Err(Invalid::Fields(errors)) }
}
