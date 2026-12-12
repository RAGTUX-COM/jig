//! The resolved command tree.
//!
//! A [`Schema`] is what every frontend renders: the CLI builds its argument
//! parser and help from it, the web UI builds forms from it, and
//! `jig --dump` prints it as JSON. It contains no expressions to evaluate,
//! only source text for display.

use crate::types::Type;
use crate::value::Value;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Schema {
    /// Absolute path of the root jigfile.
    pub jigfile: PathBuf,
    pub root: ModuleSchema,
}

impl Schema {
    /// The module at `path`; the empty path is the root.
    pub fn module<S: AsRef<str>>(&self, path: &[S]) -> Option<&ModuleSchema> {
        path.iter().try_fold(&self.root, |m, seg| m.module(seg.as_ref()))
    }

    /// The recipe at `path`. The last segment may be an alias.
    pub fn recipe<S: AsRef<str>>(&self, path: &[S]) -> Option<&RecipeSchema> {
        let (name, modules) = path.split_last()?;
        self.module(modules)?.recipe(name.as_ref())
    }

    /// Every recipe, depth first, parents before children.
    pub fn all_recipes(&self) -> Vec<&RecipeSchema> {
        fn walk<'a>(m: &'a ModuleSchema, out: &mut Vec<&'a RecipeSchema>) {
            out.extend(m.recipes.iter());
            m.modules.iter().for_each(|c| walk(c, out));
        }
        let mut out = Vec::new();
        walk(&self.root, &mut out);
        out
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModuleSchema {
    /// Empty for the root module.
    pub name: String,
    /// Names from the root down to this module; empty for the root.
    pub path: Vec<String>,
    pub doc: Option<String>,
    /// Help heading this module is listed under in its parent.
    pub group: Option<String>,
    pub private: bool,
    /// File this module was loaded from.
    pub source: PathBuf,
    /// Name of the `[default]` recipe, run when the module is invoked bare.
    pub default_recipe: Option<String>,
    /// In declaration order.
    pub recipes: Vec<RecipeSchema>,
    /// In declaration order.
    pub modules: Vec<ModuleSchema>,
}

impl ModuleSchema {
    /// A recipe by name or alias, including hidden aliases.
    pub fn recipe(&self, name: &str) -> Option<&RecipeSchema> {
        self.recipes.iter().find(|r| r.name == name || r.aliases.iter().chain(&r.hidden_aliases).any(|a| a == name))
    }

    pub fn module(&self, name: &str) -> Option<&ModuleSchema> {
        self.modules.iter().find(|m| m.name == name)
    }

    pub fn default(&self) -> Option<&RecipeSchema> {
        self.recipe(self.default_recipe.as_deref()?)
    }

    /// First line of the doc comment.
    pub fn summary(&self) -> Option<&str> {
        summary(&self.doc)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecipeSchema {
    pub name: String,
    /// Module path followed by the recipe name, e.g. `["db", "migrate"]`.
    pub path: Vec<String>,
    /// Full doc comment; the first line is the summary.
    pub doc: Option<String>,
    /// Help heading this recipe is listed under.
    pub group: Option<String>,
    pub private: bool,
    pub aliases: Vec<String>,
    /// Aliases marked `[private]`: runnable, but never listed or completed.
    #[serde(default)]
    pub hidden_aliases: Vec<String>,
    /// Positionals and options in declaration order.
    pub params: Vec<ParamSchema>,
    pub examples: Vec<Example>,
    /// Dependencies in display form, e.g. `build --release`.
    pub dependencies: Vec<String>,
    /// Whether the recipe asks for confirmation before running.
    pub confirm: bool,
    pub source: SourceLocation,
}

impl RecipeSchema {
    pub fn summary(&self) -> Option<&str> {
        summary(&self.doc)
    }

    pub fn param(&self, name: &str) -> Option<&ParamSchema> {
        self.params.iter().find(|p| p.name == name)
    }

    pub fn positionals(&self) -> impl Iterator<Item = &ParamSchema> {
        self.params.iter().filter(|p| p.kind == ParamKind::Positional)
    }

    pub fn options(&self) -> impl Iterator<Item = &ParamSchema> {
        self.params.iter().filter(|p| p.kind != ParamKind::Positional)
    }
}

fn summary(doc: &Option<String>) -> Option<&str> {
    doc.as_deref().and_then(|d| d.lines().next()).map(str::trim).filter(|s| !s.is_empty())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceLocation {
    pub file: PathBuf,
    /// 1-based.
    pub line: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Example {
    pub command: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ParamKind {
    Positional,
    Option { short: Option<char> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParamSchema {
    /// Without leading dashes, e.g. `dry-run`.
    pub name: String,
    #[serde(flatten)]
    pub kind: ParamKind,
    #[serde(rename = "type")]
    pub ty: Type,
    /// True when the caller must supply a value.
    pub required: bool,
    pub default: Option<DefaultSchema>,
    pub doc: Option<String>,
    /// True for a bool option defaulting to true: it also accepts `--no-<name>`.
    pub negatable: bool,
    /// Name of the environment variable the value is exported as.
    pub env_name: String,
}

impl ParamSchema {
    pub fn is_positional(&self) -> bool {
        self.kind == ParamKind::Positional
    }

    /// A bool option: takes no value on the command line.
    pub fn is_flag(&self) -> bool {
        !self.is_positional() && self.ty.is_bool()
    }

    pub fn short(&self) -> Option<char> {
        match self.kind {
            ParamKind::Option { short } => short,
            ParamKind::Positional => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DefaultSchema {
    /// The default expression as written, e.g. `"dev"` or `` `git branch --show-current` ``.
    pub source: String,
    /// The value, when the expression is a constant.
    pub value: Option<Value>,
    /// The environment variable read by an `env("NAME", ...)` default.
    pub env: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recipe(name: &str, path: &[&str]) -> RecipeSchema {
        RecipeSchema {
            name: name.into(),
            path: path.iter().map(|s| s.to_string()).collect(),
            doc: Some("Summary line\n\nMore detail.".into()),
            group: None,
            private: false,
            aliases: vec!["m".into()],
            hidden_aliases: vec!["hidden".into()],
            params: vec![ParamSchema {
                name: "dry-run".into(),
                kind: ParamKind::Option { short: Some('n') },
                ty: Type::Bool,
                required: false,
                default: None,
                doc: None,
                negatable: false,
                env_name: "dry_run".into(),
            }],
            examples: vec![],
            dependencies: vec![],
            confirm: false,
            source: SourceLocation { file: "jigfile".into(), line: 1 },
        }
    }

    fn module(name: &str, path: &[&str], recipes: Vec<RecipeSchema>, modules: Vec<ModuleSchema>) -> ModuleSchema {
        ModuleSchema {
            name: name.into(),
            path: path.iter().map(|s| s.to_string()).collect(),
            doc: None,
            group: None,
            private: false,
            source: "jigfile".into(),
            default_recipe: None,
            recipes,
            modules,
        }
    }

    #[test]
    fn lookup() {
        let db = module("db", &["db"], vec![recipe("migrate", &["db", "migrate"])], vec![]);
        let schema =
            Schema { jigfile: "jigfile".into(), root: module("", &[], vec![recipe("build", &["build"])], vec![db]) };
        assert_eq!(schema.recipe(&["build"]).unwrap().name, "build");
        assert_eq!(schema.recipe(&["db", "migrate"]).unwrap().name, "migrate");
        assert_eq!(schema.recipe(&["db", "m"]).unwrap().name, "migrate");
        assert_eq!(schema.recipe(&["db", "hidden"]).unwrap().name, "migrate");
        assert!(schema.recipe(&["db"]).is_none());
        assert!(schema.recipe::<&str>(&[]).is_none());
        assert_eq!(schema.module(&["db"]).unwrap().name, "db");
        assert_eq!(schema.all_recipes().len(), 2);
        assert_eq!(schema.recipe(&["build"]).unwrap().summary(), Some("Summary line"));
    }

    #[test]
    fn param_json_shape() {
        let r = recipe("build", &["build"]);
        let json = serde_json::to_value(&r.params[0]).unwrap();
        assert_eq!(json["kind"], "option");
        assert_eq!(json["short"], "n");
        assert_eq!(json["type"]["kind"], "bool");
        let back: ParamSchema = serde_json::from_value(json).unwrap();
        assert_eq!(back, r.params[0]);
        assert!(back.is_flag());
    }
}
