//! Parser for jigfiles: source text in, [`ast::File`] and diagnostics out.
//!
//! The language is specified in `docs/DESIGN.md`, section 1. The parser is
//! hand-written and purely syntactic: it checks nothing about names, types
//! or the order of parameters, which is the engine's job.
//!
//! # Guarantees
//!
//! - [`parse`] never panics and always terminates, whatever the input.
//! - Every item that parses is in the returned file. An item with a syntax
//!   error is left out and produces exactly one diagnostic; parsing resumes
//!   at the next line that starts an item in column one.
//! - Spans are byte offsets into the source as given, `\r\n` included.
//!
//! # Limits
//!
//! Brackets, interpolations, `!` and `else if` may nest about 64 deep, and an
//! expression tree may be 128 levels deep (a chain `a + b + ...` adds one
//! level per operator). Beyond that the item is rejected with a diagnostic,
//! so that neither the parser nor anything that later walks the tree can
//! overflow the stack on hostile input.
//!
//! # Shape of the tree
//!
//! Where the AST leaves room, the parser is consistent about these points:
//!
//! - An identifier's span covers exactly its name: a parameter `--dry-run -n`
//!   has the name `dry-run` and the short `n`, each spanning only itself.
//! - A string or backtick with no interpolation is exactly one
//!   [`StrPart::Lit`](ast::StrPart) (an empty one for `""`); with
//!   interpolations, no `Lit` part is empty.
//! - `\r\n` inside a string, backtick or body becomes `\n` in the value.
//! - Body lines are joined with `\n` and there is no newline after the last.
//!   The span of a [`Fragment::Text`](ast::Fragment) covers the source it
//!   came from, including the indentation that was stripped from its lines.

mod body;
mod expr;
mod items;
mod lexer;
mod params;
mod parser;
mod suggest;

#[cfg(test)]
mod tests;

use jig_model::{Diagnostic, FileId, ast};

/// The result of parsing one file.
#[derive(Clone, Debug, PartialEq)]
pub struct Parsed {
    /// Every item that parsed, in source order.
    pub file: ast::File,
    /// Syntax errors, in source order. Empty when the whole file parsed.
    pub diagnostics: Vec<Diagnostic>,
}

/// Parses the text of one jigfile. `file` is recorded in every span.
pub fn parse(file: FileId, source: &str) -> Parsed {
    if source.len() > u32::MAX as usize {
        // Spans hold 32-bit offsets.
        let diagnostic = Diagnostic::error("file is too large").with_note("a jigfile can be at most 4 GiB");
        return Parsed { file: ast::File { file, items: Vec::new() }, diagnostics: vec![diagnostic] };
    }
    let (items, diagnostics) = parser::Parser::new(file, source).parse_file();
    Parsed { file: ast::File { file, items }, diagnostics }
}
