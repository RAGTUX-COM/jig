//! Lowering checked modules to the serialisable [`Schema`].

use crate::project::{Module, Recipe};
use jig_model::schema::{ModuleSchema, ParamKind, ParamSchema, RecipeSchema, SourceLocation};
use jig_model::{Schema, SourceMap};
use std::path::Path;

pub(crate) fn schema(jigfile: &Path, modules: &[Module], sources: &SourceMap) -> Schema {
    Schema { jigfile: jigfile.to_path_buf(), root: module_schema(0, modules, sources) }
}

fn module_schema(index: usize, modules: &[Module], sources: &SourceMap) -> ModuleSchema {
    let module = &modules[index];
    ModuleSchema {
        name: module.name.clone(),
        path: module.path.clone(),
        doc: module.doc.clone(),
        group: module.group.clone(),
        private: module.private,
        source: module.file_path.clone(),
        default_recipe: module.default_recipe.map(|r| module.recipes[r].name.clone()),
        recipes: {
            // The (listed, hidden) aliases of each recipe.
            let mut aliases: Vec<(Vec<String>, Vec<String>)> = vec![Default::default(); module.recipes.len()];
            for alias in &module.aliases {
                let (listed, hidden) = &mut aliases[alias.target];
                if alias.private { hidden.push(alias.name.clone()) } else { listed.push(alias.name.clone()) }
            }
            module
                .recipes
                .iter()
                .zip(aliases)
                .map(|(recipe, (listed, hidden))| recipe_schema(module, recipe, listed, hidden, sources))
                .collect()
        },
        modules: module.children.iter().map(|child| module_schema(*child, modules, sources)).collect(),
    }
}

fn recipe_schema(
    module: &Module,
    recipe: &Recipe,
    aliases: Vec<String>,
    hidden_aliases: Vec<String>,
    sources: &SourceMap,
) -> RecipeSchema {
    let mut path = module.path.clone();
    path.push(recipe.name.clone());
    let name_span = recipe.ast.name.span;
    let file = sources.get(name_span.file);
    RecipeSchema {
        name: recipe.name.clone(),
        path,
        doc: recipe.doc.clone(),
        group: recipe.group.clone(),
        private: recipe.private,
        aliases,
        hidden_aliases,
        params: recipe
            .params
            .iter()
            .map(|param| ParamSchema {
                name: param.name.clone(),
                kind: if param.option { ParamKind::Option { short: param.short } } else { ParamKind::Positional },
                ty: param.ty.clone(),
                required: param.required,
                default: param.default_schema.clone(),
                doc: param.doc.clone(),
                negatable: param.negatable,
                env_name: param.env_name.clone(),
            })
            .collect(),
        examples: recipe.examples.clone(),
        dependencies: recipe.deps.iter().map(|dep| dep.display.clone()).collect(),
        confirm: recipe.confirm.is_some(),
        source: SourceLocation {
            file: file.path().to_path_buf(),
            line: file.line_col(name_span.start as usize).0 as u32,
        },
    }
}

/// The recipe as written: doc comment, attributes, signature and body.
pub(crate) fn recipe_source(recipe: &Recipe, sources: &SourceMap) -> String {
    let ast = &recipe.ast;
    let file = sources.get(ast.span.file);
    let text = file.text();

    let start = ast.attributes.iter().map(|a| a.span.start).chain([ast.span.start, ast.name.span.start]).min();
    let mut first_line = file.line_col(start.unwrap_or(ast.span.start) as usize).0;
    // The doc comment is the run of `#` lines directly above.
    while first_line > 1 && file.line_text(first_line - 1).starts_with('#') {
        first_line -= 1;
    }

    let ends = ast.deps.iter().map(|d| d.span.end).chain([ast.span.end, ast.body.span.end]);
    let mut end = ends.max().unwrap_or(ast.span.end) as usize;
    end = end.min(text.len());
    // Finish the last line (it may carry a trailing comment), unless the
    // span already ends at a line break.
    if !text[..end].ends_with('\n') {
        end = text[end..].find('\n').map_or(text.len(), |offset| end + offset);
    }

    let mut source = text[file.line_start(first_line)..end].trim_end().to_string();
    source.push_str(if source.contains("\r\n") { "\r\n" } else { "\n" });
    source
}
