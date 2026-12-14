//! The command-line frontend of jig.
//!
//! This crate turns a [`Schema`](jig_model::Schema) into a command line: it
//! parses argv into an [`Action`], renders help, lists, usage errors and
//! jigfile diagnostics, and reports run progress on the terminal. It knows
//! nothing about the jigfile language or how recipes run.
//!
//! # How a binary uses it
//!
//! ```text
//! let argv: Vec<OsString> = std::env::args_os().collect();
//!
//! // 1. What is needed before anything is loaded: `--file` and `--color`.
//! let early = jig_cli::early_args(&argv);
//! // 2. Colour (decided per stream), width, locale, working directory.
//! let ctx = jig_cli::Context::from_env(early.color);
//!
//! // 3. Load the jigfile. If that fails and the request needs one, print
//! //    why and exit 1; `--version`, `--init`, `--completions` and help
//! //    for jig itself (`early.standalone()`) carry on without a schema.
//! let project = match load(early.file) {
//!     Ok(project) => Some(project),
//!     Err(Load::Failed(e)) if !early.standalone() => {
//!         eprint!("{}", jig_cli::render_diagnostics(&e.sources, &e.diagnostics, &ctx));
//!         std::process::exit(1);
//!     }
//!     Err(_) => None, // not found: `parse` reports `NoJigfile` if it matters
//! };
//!
//! // 4. Parse, then act.
//! match jig_cli::parse(&argv, project.as_ref().map(|p| p.schema()), &ctx) {
//!     Ok(Action::Print(text)) => print!("{text}"),
//!     Ok(Action::Run { invocation, flags }) => {
//!         // `cancel` is the token the binary's signal handler sets: a
//!         // `[confirm]` prompt then stops waiting for an answer.
//!         let mut sink = jig_cli::TerminalSink::new(&ctx, flags).cancel(cancel.clone());
//!         let status = project.run(&invocation, &options(flags), &mut sink);
//!         std::process::exit(status.exit_code());
//!     }
//!     Ok(other) => { /* Dump, Show, Ui, Lsp, Completions, Init */ }
//!     Err(err) => {
//!         eprint!("{err}");
//!         std::process::exit(err.exit_code());
//!     }
//! }
//! ```
//!
//! Help and lists are styled for stdout ([`Context::out`]); errors,
//! diagnostics, prompts and run progress for stderr ([`Context::err`]). All
//! colour comes from one palette of roles ([`Role`]) restricted to the 16
//! ANSI colours, so output follows the terminal's theme.
//!
//! # The interactive parts
//!
//! ```text
//! // The values of `choices(...)` parameters come from the engine.
//! let choices = |recipe: &[String], param: &str| project.choices(recipe, param, &options);
//!
//! match jig_cli::parse(&argv, schema, &ctx) {
//!     // A completion script calling back. Print the answer and nothing
//!     // else: `early.complete` says not to report load problems either.
//!     Ok(Action::Complete(request)) => print!("{}", request.respond(schema, &choices)),
//!     Ok(Action::Completions(shell)) => print!("{}", jig_cli::render_completion_script(&shell, &ctx)?),
//!     // `--choose`: pick a recipe, then carry on as if it had been named.
//!     Ok(Action::Choose { flags }) => match jig_cli::choose_recipe(schema, &ctx) {
//!         Some(path) => handle(jig_cli::parse_recipe(schema, &path, flags, &ctx)),
//!         None => std::process::exit(130),
//!     },
//!     // Required arguments are missing: ask for them if someone is there.
//!     Err(err) => {
//!         if let CliErrorKind::MissingArguments { recipe, invocation, missing, flags } = err.kind() {
//!             let recipe = schema.recipe(recipe).unwrap();
//!             match jig_cli::prompt_missing_with(recipe, invocation.clone(), missing, *flags, &choices, &ctx) {
//!                 PromptOutcome::Completed(invocation) => return run(invocation, *flags),
//!                 PromptOutcome::Cancelled => std::process::exit(130),
//!                 PromptOutcome::NotInteractive => {}
//!             }
//!         }
//!         eprint!("{err}");
//!         std::process::exit(err.exit_code());
//!     }
//!     ...
//! }
//! ```
//!
//! Problems only the engine can find in an argument (a value outside a
//! `choices(...)` list, a path that does not exist) are turned into the
//! same kind of usage error with [`argument_error`] or [`argument_errors`].
//!
//! `examples/preview.rs` contains this flow in full (`act_as_jig`).
//!
//! See `docs/DESIGN.md`, section 2, for the command-line contract.

mod args;
mod complete;
mod diag;
mod error;
mod globals;
mod help;
mod prompt;
mod sink;
mod style;
mod suggest;
mod term;
mod text;
mod widgets;

pub use args::{
    Action, EarlyArgs, RunFlags, argument_error, argument_errors, clap_command, early_args, parse, parse_recipe,
};
pub use complete::{
    Candidate, ChoiceResolver, CompletionRequest, Completions, Fallback, Shell, complete, render_completion_script,
    render_completions,
};
pub use diag::render_diagnostics;
pub use error::{CliError, CliErrorKind, render_error, render_warning};
pub use help::{render_list, render_module_help, render_recipe_help, render_root_help};
#[doc(hidden)]
pub use prompt::scripted;
pub use prompt::{
    PromptOutcome, choose_recipe, equivalent_command, is_interactive, prompt_missing, prompt_missing_with,
};
pub use sink::{ConfirmInput, TerminalSink};
pub use style::{ColorChoice, Context, DEFAULT_WIDTH, MAX_WIDTH, Role, Styling};
