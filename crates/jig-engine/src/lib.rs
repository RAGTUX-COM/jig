//! jig-engine: load, check, lower to a schema, evaluate and run jigfiles.
//!
//! See `docs/DESIGN.md` for the language and the contracts.

mod args;
mod check;
mod dotenv;
mod eval;
mod exec;
mod interrupt;
mod load;
mod lower;
mod project;
mod quote;
mod render;
mod run;
mod shell;
mod shlex;
mod suggest;

pub use args::ArgumentError;
pub use exec::StdioMode;
pub use load::{Overlay, find_jigfile};
pub use project::{LoadError, Project, RunOptions};

/// Parse one source file with `jig-syntax`.
fn parse_source(file: jig_model::FileId, source: &str) -> (jig_model::ast::File, Vec<jig_model::Diagnostic>) {
    let parsed = jig_syntax::parse(file, source);
    (parsed.file, parsed.diagnostics)
}

#[cfg(test)]
mod tests;
