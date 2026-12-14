//! The `jig` binary: wires the parser, engine, command-line frontend and web
//! server together. See `docs/DESIGN.md` section 3 for the flow.

mod backend;
mod lsp;

use jig_cli::{Action, CliError, CliErrorKind, Context, PromptOutcome, RunFlags, TerminalSink};
use jig_engine::{LoadError, Project, RunOptions, StdioMode, find_jigfile};
use jig_model::{CancelToken, Invocation, Schema, StepStatus};
use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, OnceLock};

const STARTER_JIGFILE: &str = r#"# Run `jig` to see the recipes in this file and `jig <recipe> --help` for
# the arguments of one.

# Print a greeting
[example("jig hello jig --shout")]
hello(
    name: string = "world",   # Who to greet
    --shout,                  # Use capital letters
):
    msg="hello $name"
    if $shout; then msg=$(printf '%s' "$msg" | tr '[:lower:]' '[:upper:]'); fi
    echo "$msg"
"#;

/// Exit code for a cancelled prompt or picker, as for Ctrl-C.
const CANCELLED: i32 = 130;

fn main() {
    let code = run();
    let _ = std::io::stdout().flush();
    std::process::exit(code);
}

fn run() -> i32 {
    let argv: Vec<OsString> = std::env::args_os().collect();
    let early = jig_cli::early_args(&argv);
    let mut ctx = Context::from_env(early.color);
    ctx.version = env!("CARGO_PKG_VERSION").to_string();

    let cwd = match std::env::current_dir() {
        Ok(dir) => dir,
        Err(e) => return fail(&ctx, &format!("cannot determine the working directory: {e}")),
    };

    // `--version`, `--init`, printing a completion script and `--lsp` (each
    // document finds its own) never need the jigfile.
    let needs_jigfile = !(early.version || early.init || early.completions || early.lsp);
    let jigfile = if needs_jigfile { early.file.clone().or_else(|| find_jigfile(&cwd)) } else { None };
    let (project, load_error) = match jigfile.as_deref().map(Project::load) {
        None => (None, None),
        Some(Ok(project)) => (Some(Arc::new(project)), None),
        Some(Err(error)) => (None, Some(error)),
    };

    // A completion callback must never print anything but candidates.
    let app = App { ctx, cwd, jigfile, project, load_error, silent: early.complete };
    let parsed = jig_cli::parse(&argv, app.schema(), &app.ctx);
    app.handle(parsed)
}

struct App {
    ctx: Context,
    cwd: PathBuf,
    jigfile: Option<PathBuf>,
    project: Option<Arc<Project>>,
    /// Why the jigfile could not be loaded, when it exists but is broken.
    load_error: Option<LoadError>,
    /// Suppress diagnostics: set for completion callbacks.
    silent: bool,
}

impl App {
    fn schema(&self) -> Option<&Schema> {
        self.project.as_deref().map(Project::schema)
    }

    /// The allowed values of a `choices(...)` parameter, for completion and prompts.
    /// The command runs in jig's own process group, so Ctrl-C stops it too.
    fn choices(&self, recipe: &[String], param: &str) -> Result<Vec<String>, String> {
        let project = self.project.as_ref().ok_or("no jigfile")?;
        project.choices(recipe, param, &self.options(StdioMode::Inherit, false, CancelToken::new()))
    }

    fn options(&self, stdio: StdioMode, dry_run: bool, cancel: CancelToken) -> RunOptions {
        RunOptions { invocation_dir: self.cwd.clone(), stdio, dry_run, cancel }
    }

    /// Act on the outcome of parsing the command line. Missing arguments are
    /// asked for when the session is interactive.
    fn handle(&self, parsed: Result<Action, CliError>) -> i32 {
        let error = match parsed {
            Ok(action) => return self.act(action),
            Err(error) => error,
        };
        if let CliErrorKind::MissingArguments { recipe, invocation, missing, flags } = error.kind()
            && let Some(schema) = self.schema().and_then(|s| s.recipe(recipe))
        {
            let choices = |recipe: &[String], param: &str| self.choices(recipe, param);
            match jig_cli::prompt_missing_with(schema, invocation.clone(), missing, *flags, &choices, &self.ctx) {
                PromptOutcome::Completed(invocation) => return self.run_recipe(&invocation, *flags),
                PromptOutcome::Cancelled => return CANCELLED,
                PromptOutcome::NotInteractive => {}
            }
        }
        // Without a loadable jigfile the command line means nothing: say why it failed to load.
        if matches!(error.kind(), CliErrorKind::NoJigfile) && self.load_error.is_some() {
            return self.no_jigfile();
        }
        eprint!("{error}");
        error.exit_code()
    }

    fn act(&self, action: Action) -> i32 {
        match action {
            // Help was asked for while the jigfile is broken: show what is
            // wrong as well as jig's own help.
            Action::Print(text) if self.load_error.is_some() && !self.silent => {
                self.no_jigfile();
                print(&text);
                1
            }
            Action::Print(text) => print(&text),
            Action::Init => self.init(),
            Action::Completions(shell) => match jig_cli::render_completion_script(&shell, &self.ctx) {
                Ok(script) => print(&script),
                Err(error) => {
                    eprint!("{error}");
                    error.exit_code()
                }
            },
            Action::Complete(request) => {
                let choices = |recipe: &[String], param: &str| self.choices(recipe, param);
                print(&request.respond(self.schema(), &choices))
            }
            Action::Choose { flags } => {
                let Some(schema) = self.schema() else { return self.no_jigfile() };
                // Without a terminal the picker reports the problem itself.
                let interactive = jig_cli::is_interactive();
                match jig_cli::choose_recipe(schema, &self.ctx) {
                    Some(path) => self.handle(jig_cli::parse_recipe(schema, &path, flags, &self.ctx)),
                    None if interactive => CANCELLED,
                    None => 2,
                }
            }
            Action::Run { invocation, flags } => self.run_recipe(&invocation, flags),
            Action::Dump => {
                let Some(schema) = self.schema() else { return self.no_jigfile() };
                match serde_json::to_string_pretty(schema) {
                    Ok(json) => print(&format!("{json}\n")),
                    Err(e) => fail(&self.ctx, &format!("cannot serialise the schema: {e}")),
                }
            }
            Action::Show(path) => {
                let Some(project) = &self.project else { return self.no_jigfile() };
                match project.recipe_source(&path) {
                    Some(source) => print(&format!("{}\n", source.trim_end())),
                    None => fail(&self.ctx, &format!("no recipe `{}`", path.join(" "))),
                }
            }
            Action::Ui { port, open } => self.serve(port, open),
            Action::Lsp => lsp::serve(),
        }
    }

    fn run_recipe(&self, invocation: &Invocation, flags: RunFlags) -> i32 {
        let Some(project) = &self.project else { return self.no_jigfile() };
        if !flags.quiet && !project.warnings().is_empty() {
            eprint!("{}", jig_cli::render_diagnostics(project.sources(), project.warnings(), &self.ctx));
        }
        // Bad values that only the engine can detect (a missing path, a
        // value outside a `choices(...)` set) are usage errors like any other.
        let problems =
            project.check_arguments(invocation, &self.options(StdioMode::Inherit, false, CancelToken::new()));
        if !problems.is_empty()
            && let Some(recipe) = project.schema().recipe(&invocation.recipe)
        {
            let problems: Vec<_> = problems.into_iter().map(|p| (p.param, p.message, p.help)).collect();
            let error = jig_cli::argument_errors(recipe, &problems, &self.ctx);
            eprint!("{error}");
            return error.exit_code();
        }
        let options = self.options(StdioMode::Inherit, flags.dry_run, cancel_on_termination());
        // The sink watches the token so that a confirmation prompt gives way to SIGTERM.
        let mut sink = TerminalSink::new(&self.ctx, flags).cancel(options.cancel.clone());
        let status = project.run(invocation, &options, &mut sink);
        // A run stopped by SIGTERM or SIGHUP reports that signal, whether it
        // interrupted a script (cancelled) or a confirmation prompt (declined).
        match (&status, TERMINATED_BY.load(Ordering::SeqCst)) {
            (StepStatus::Success, _) | (_, 0) => status.exit_code(),
            (_, signal) => 128 + signal,
        }
    }

    fn serve(&self, port: Option<u16>, open: bool) -> i32 {
        let Some(jigfile) = &self.jigfile else { return self.no_jigfile() };
        // A broken jigfile does not stop the UI: it shows the errors and
        // recovers when the file is fixed.
        if self.load_error.is_some() {
            self.no_jigfile();
        }
        // Scripts run without a terminal under the web UI, which renders ANSI
        // colour itself, so ask tools to keep colouring their output.
        if std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty()) {
            // SAFETY: no other threads exist yet; the server starts below.
            unsafe {
                std::env::set_var("CLICOLOR_FORCE", "1");
                std::env::set_var("FORCE_COLOR", "1");
            }
        }
        let backend = backend::EngineBackend::new(jigfile.clone(), self.cwd.clone(), self.project.clone());
        let options = jig_server::ServeOptions { port: port.unwrap_or(0), open };
        match jig_server::serve(Arc::new(backend), options) {
            Ok(()) => 0,
            Err(e) => fail(&self.ctx, &format!("cannot start the web UI: {e}")),
        }
    }

    fn init(&self) -> i32 {
        let path = self.cwd.join("jigfile");
        let file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path);
        match file.and_then(|mut f| f.write_all(STARTER_JIGFILE.as_bytes())) {
            Ok(()) => {
                eprintln!("Wrote {}", path.display());
                0
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                fail(&self.ctx, &format!("`{}` already exists", path.display()))
            }
            Err(e) => fail(&self.ctx, &format!("cannot write `{}`: {e}", path.display())),
        }
    }

    /// Report that there is no usable jigfile: the load errors if it is
    /// broken, otherwise that none was found. Returns the exit code.
    fn no_jigfile(&self) -> i32 {
        match &self.load_error {
            Some(_) if self.silent => 1,
            Some(error) => {
                eprint!("{}", jig_cli::render_diagnostics(&error.sources, &error.diagnostics, &self.ctx));
                1
            }
            None => fail(&self.ctx, "no jigfile found"),
        }
    }
}

/// Write to stdout, treating a closed pipe (`jig --list | head`) as success.
fn print(text: &str) -> i32 {
    let mut out = std::io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Ok(()) => 0,
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => 0,
        Err(_) => 1,
    }
}

fn fail(ctx: &Context, message: &str) -> i32 {
    eprint!("{}", jig_cli::render_error(message, ctx));
    1
}

static TERMINATION: OnceLock<CancelToken> = OnceLock::new();
/// The signal that cancelled the run, or zero.
static TERMINATED_BY: AtomicI32 = AtomicI32::new(0);

/// A token that is cancelled when jig receives SIGTERM or SIGHUP, so the
/// running script is stopped too. Ctrl-C needs no handling here: the terminal
/// delivers SIGINT to the script directly.
fn cancel_on_termination() -> CancelToken {
    let token = TERMINATION.get_or_init(CancelToken::new).clone();
    #[cfg(unix)]
    {
        extern "C" fn on_signal(signal: libc::c_int) {
            // Only atomic loads and stores: async-signal-safe.
            TERMINATED_BY.store(signal, Ordering::SeqCst);
            if let Some(token) = TERMINATION.get() {
                token.cancel();
            }
        }
        let handler = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
        // SAFETY: the handler only touches an atomic flag.
        unsafe {
            libc::signal(libc::SIGTERM, handler);
            libc::signal(libc::SIGHUP, handler);
        }
    }
    token
}
