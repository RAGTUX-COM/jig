//! The jigfile language for [tree-sitter](https://tree-sitter.github.io/):
//! a tree for highlighting and folding (`docs/DESIGN.md`, section 1, of
//! jig's repository). It accepts some text jig refuses; `jig --lsp` says
//! what jig itself finds wrong.
//!
//! ```
//! let code = "build(--release):\n    cargo build {{--release}}\n";
//! let mut parser = tree_sitter::Parser::new();
//! parser.set_language(&tree_sitter_jig::LANGUAGE.into()).unwrap();
//! let tree = parser.parse(code, None).unwrap();
//! assert!(!tree.root_node().has_error());
//! ```

use tree_sitter_language::LanguageFn;

extern "C" {
    fn tree_sitter_jig() -> *const ();
}

/// The grammar.
pub const LANGUAGE: LanguageFn = unsafe { LanguageFn::from_raw(tree_sitter_jig) };

/// The content of the [`node-types.json`] file for this grammar.
///
/// [`node-types.json`]: https://tree-sitter.github.io/tree-sitter/using-parsers/6-static-node-types
pub const NODE_TYPES: &str = include_str!("../../src/node-types.json");

/// The highlight query, on tree-sitter's conventional capture names.
pub const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/highlights.scm");

#[cfg(test)]
mod tests {
    #[test]
    fn the_grammar_loads_and_its_query_compiles() {
        let language = super::LANGUAGE.into();
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&language).expect("the grammar loads");
        tree_sitter::Query::new(&language, super::HIGHLIGHTS_QUERY).expect("the query compiles");
    }

    #[test]
    fn the_example_jigfiles_parse_without_errors() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&super::LANGUAGE.into()).unwrap();
        for file in [
            "jigfile",
            "examples/demo/jigfile",
            "examples/demo/db.jig",
            "examples/demo/containers.jig",
        ] {
            let Ok(text) = std::fs::read_to_string(root.join(file)) else {
                continue; // a copy of this crate outside jig's repository
            };
            let tree = parser.parse(&text, None).unwrap();
            assert!(
                !tree.root_node().has_error(),
                "{file}: {}",
                tree.root_node().to_sexp()
            );
        }
    }
}
