//! A request to run one recipe.

use crate::value::Value;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A recipe and the arguments explicitly supplied for it.
///
/// Frontends build this (the CLI from argv, the web UI from a form) and hand
/// it to the engine. Parameters that are absent from `args` take their
/// defaults. The engine re-validates every value, so frontends may validate
/// early for better messages but need not be trusted.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Invocation {
    /// Full path of the recipe, e.g. `["db", "migrate"]`.
    pub recipe: Vec<String>,
    /// Supplied values keyed by parameter name (no leading dashes).
    #[serde(default)]
    pub args: BTreeMap<String, Value>,
}

impl Invocation {
    pub fn new<S: Into<String>>(recipe: impl IntoIterator<Item = S>) -> Self {
        Invocation { recipe: recipe.into_iter().map(Into::into).collect(), args: BTreeMap::new() }
    }

    pub fn arg(mut self, name: impl Into<String>, value: impl Into<Value>) -> Self {
        self.args.insert(name.into(), value.into());
        self
    }
}
