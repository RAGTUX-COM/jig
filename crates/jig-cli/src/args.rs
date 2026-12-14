//! Turning argv into an [`Action`].
//!
//! Parsing happens in three stages:
//!
//! 1. jig's own options, up to the first word that is not an option. Clap
//!    parses these with a trailing var-arg that captures everything after.
//! 2. Routing: the captured words are walked through modules to a recipe.
//!    Only the chosen recipe gets a parser, so start-up cost does not grow
//!    with the size of the jigfile, and every error knows exactly where in
//!    the tree it happened.
//! 3. The recipe's own arguments, with a clap command built from its
//!    parameters. Values are converted with [`Type::parse`] and
//!    required-ness is checked here rather than by clap, so that missing
//!    arguments are reported together with the partially built invocation.

use crate::complete::{CompletionRequest, Shell, unknown_shell};
use crate::error::{CliError, CliErrorKind, ErrorBuilder, markup, offending};
use crate::globals::{self, GLOBALS};
use crate::prompt::shell_word;
use crate::style::{ColorChoice, Context, Role};
use crate::text::{self, Rich, Row};
use crate::{help, suggest};
use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{Arg, ArgAction, ArgMatches, Command};
use jig_model::schema::{ModuleSchema, ParamSchema, RecipeSchema, Schema};
use jig_model::{Invocation, Type, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::PathBuf;

/// jig's global flags that affect how a recipe runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunFlags {
    /// `-n`: print scripts instead of running them.
    pub dry_run: bool,
    /// `-x`: print each script before running it.
    pub trace: bool,
    /// `-q`: suppress jig's own output.
    pub quiet: bool,
    /// `-y`: answer yes to `[confirm]`.
    pub yes: bool,
}

/// What the command line asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Run a recipe.
    Run { invocation: Invocation, flags: RunFlags },
    /// Print this text (help, overview, list or version) to stdout.
    Print(String),
    /// `--dump`: print the schema as JSON.
    Dump,
    /// `--show`: print the source of the recipe at this canonical path.
    Show(Vec<String>),
    /// `--ui`: serve the web UI.
    Ui { port: Option<u16>, open: bool },
    /// `--lsp`: serve diagnostics to an editor over the Language Server
    /// Protocol. Needs no jigfile: each document finds its own.
    Lsp,
    /// `--completions <SHELL>`: print the completion script for this
    /// (validated) shell; see [`render_completion_script`](crate::render_completion_script).
    Completions(String),
    /// `--complete ...`: a completion script is asking what to offer.
    /// Answer on stdout with [`CompletionRequest::respond`] and nothing else.
    Complete(CompletionRequest),
    /// `--choose`: let the person pick a recipe, then run it with `flags`;
    /// see [`choose_recipe`](crate::choose_recipe) and [`parse_recipe`].
    Choose { flags: RunFlags },
    /// `--init`: write a starter jigfile.
    Init,
}

/// What can be learned from argv before a jigfile is loaded.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EarlyArgs {
    /// `--file`.
    pub file: Option<PathBuf>,
    /// `--color`; `Auto` when absent or invalid (the full parse reports it).
    pub color: ColorChoice,
    /// `-h` or `--help` among jig's own options.
    pub help: bool,
    /// `-V` or `--version`.
    pub version: bool,
    /// `--init`.
    pub init: bool,
    /// `--completions`.
    pub completions: bool,
    /// `--lsp`.
    pub lsp: bool,
    /// A module or recipe name follows the options.
    pub has_target: bool,
    /// This is a `--complete` callback from a completion script. `file` is
    /// then the `--file` of the command line being completed. Nothing but
    /// the answer may be printed, whatever happens while loading.
    pub complete: bool,
}

impl EarlyArgs {
    /// True when the request can be served even though no jigfile could be
    /// loaded: `--version`, `--init`, `--completions`, `--lsp`, or help for
    /// jig itself. Load errors need not be fatal in that case.
    pub fn standalone(&self) -> bool {
        self.complete || self.version || self.init || self.completions || self.lsp || (self.help && !self.has_target)
    }
}

/// Lenient pre-scan of argv (including `argv[0]`) for the options needed
/// before the jigfile is loaded. Never fails: anything it does not
/// understand is left for [`parse`] to report.
pub fn early_args(argv: &[OsString]) -> EarlyArgs {
    let args = argv.get(1..).unwrap_or(&[]);
    if args.first().is_some_and(|a| a == COMPLETE) {
        // `--complete <shell> <index> -- <program> <words...>`: the options
        // that matter are those typed before the word being completed.
        let rest: Vec<String> = args[1..].iter().map(|a| a.to_string_lossy().into_owned()).collect();
        let typed: Vec<OsString> = CompletionRequest::from_args(&rest)
            .map(|request| {
                let end = request.current.min(request.words.len());
                request.words.get(1..end).unwrap_or(&[]).iter().map(OsString::from).collect()
            })
            .unwrap_or_default();
        return EarlyArgs {
            file: scan_early(&typed).file,
            color: ColorChoice::Never,
            complete: true,
            ..EarlyArgs::default()
        };
    }
    scan_early(args)
}

fn scan_early(args: &[OsString]) -> EarlyArgs {
    let mut early = EarlyArgs::default();
    let mut args = args.iter();
    let record = |early: &mut EarlyArgs, long: &str, value: Option<OsString>| match long {
        globals::FILE => early.file = value.map(PathBuf::from).or(early.file.take()),
        globals::COLOR => {
            early.color = value.and_then(|v| v.to_str().and_then(|s| s.parse().ok())).unwrap_or(ColorChoice::Auto)
        }
        globals::HELP => early.help = true,
        globals::VERSION => early.version = true,
        globals::INIT => early.init = true,
        globals::COMPLETIONS => early.completions = true,
        globals::LSP => early.lsp = true,
        _ => {}
    };
    while let Some(arg) = args.next() {
        let Some(text) = arg.to_str() else {
            if arg.as_encoded_bytes().first() == Some(&b'-') {
                continue;
            }
            early.has_target = true;
            break;
        };
        if text == "--" {
            early.has_target = args.next().is_some();
            break;
        }
        if let Some(long) = text.strip_prefix("--") {
            let (name, attached) = match long.split_once('=') {
                Some((name, value)) => (name, Some(OsString::from(value))),
                None => (long, None),
            };
            if let Some(global) = globals::by_long(name) {
                let value = match (global.value, attached) {
                    (Some(_), None) => args.next().cloned(),
                    (_, attached) => attached,
                };
                record(&mut early, global.long, value);
            }
        } else if text.len() > 1 && text.starts_with('-') {
            let cluster = &text[1..];
            for (at, short) in cluster.char_indices() {
                let Some(global) = globals::by_short(short) else { break };
                if global.value.is_some() {
                    let attached = &cluster[at + short.len_utf8()..];
                    let value = if attached.is_empty() {
                        args.next().cloned()
                    } else {
                        Some(OsString::from(attached.strip_prefix('=').unwrap_or(attached)))
                    };
                    record(&mut early, global.long, value);
                    break;
                }
                record(&mut early, global.long, None);
            }
        } else {
            early.has_target = true;
            break;
        }
    }
    early
}

/// Parse argv (including `argv[0]`) into an [`Action`].
///
/// `schema` is `None` when no jigfile was found or it failed to load. Help
/// for jig itself, `--version`, `--init` and `--completions` still work;
/// anything else is a [`CliErrorKind::NoJigfile`] error.
pub fn parse(argv: &[OsString], schema: Option<&Schema>, ctx: &Context) -> Result<Action, CliError> {
    let args = argv.get(1..).unwrap_or(&[]);
    if args.first().is_some_and(|a| a == COMPLETE) {
        // A malformed callback gets no candidates rather than an error:
        // nothing may reach the person's screen in the middle of a line.
        let rest: Vec<String> = args[1..].iter().map(|a| a.to_string_lossy().into_owned()).collect();
        return Ok(CompletionRequest::from_args(&rest).map_or(Action::Print(String::new()), Action::Complete));
    }
    let matches = match global_command().try_get_matches_from(args) {
        Ok(matches) => matches,
        Err(err) => {
            // `jig --bogus --help` should still get help, as it does for a recipe.
            let options = args.iter().take_while(|a| a.as_encoded_bytes().first() == Some(&b'-'));
            return match help_requested(options) {
                Some(long) => Ok(Action::Print(help::render_root_help(schema, long, ctx))),
                None => Err(global_error(&err, args, schema, ctx)),
            };
        }
    };
    let flag = |id: &str| matches.get_flag(id);
    let text = |id: &'static str| -> Result<Option<String>, CliError> {
        match matches.get_one::<OsString>(id) {
            None => Ok(None),
            Some(value) => match value.to_str() {
                Some(s) => Ok(Some(s.to_string())),
                None => Err(root_error(
                    CliErrorKind::Usage,
                    offending(&format!("the value of `--{id}` is not valid UTF-8")),
                    schema,
                    ctx,
                )
                .build(ctx)),
            },
        }
    };
    let rest: Vec<OsString> = matches.get_many::<OsString>(REST).map(|v| v.cloned().collect()).unwrap_or_default();
    let flags = RunFlags {
        dry_run: flag(globals::DRY_RUN),
        trace: flag(globals::TRACE),
        quiet: flag(globals::QUIET),
        yes: flag(globals::YES),
    };

    // Help wins over everything, then the version.
    if flag(HELP_LONG) || flag(HELP_SHORT) {
        return help_for(schema, &rest, flag(HELP_LONG), ctx);
    }
    if flag(globals::VERSION) {
        return Ok(Action::Print(format!("{} {}\n", ctx.program, ctx.version)));
    }

    // `--color` is validated here even though `early_args` already consumed it leniently.
    if let Some(value) = text(globals::COLOR)?
        && value.parse::<ColorChoice>().is_err()
    {
        let suggestion = suggest::closest(&value, ColorChoice::VALUES);
        let reason = format!("expected one of {}, got `{value}`", ColorChoice::VALUES.join(", "));
        let kind = CliErrorKind::InvalidValue {
            recipe: None,
            param: globals::COLOR.to_string(),
            value,
            reason: reason.clone(),
            suggestion: suggestion.clone(),
        };
        let headline = Rich::plain("invalid value for `")
            .with(Role::Invalid, "--color <WHEN>")
            .with(Role::Plain, format!("`: {reason}"));
        return Err(root_error(kind, headline, schema, ctx).tip_if(suggestion.map(|s| did_you_mean(&s))).build(ctx));
    }
    let port = match text(globals::PORT)? {
        None => None,
        Some(value) => match value.parse::<u16>() {
            Ok(port) if port != 0 => Some(port),
            _ => {
                let reason = format!("expected a port number from 1 to 65535, got `{value}`");
                let kind = CliErrorKind::InvalidValue {
                    recipe: None,
                    param: globals::PORT.to_string(),
                    value,
                    reason: reason.clone(),
                    suggestion: None,
                };
                let headline = Rich::plain("invalid value for `")
                    .with(Role::Invalid, "--port <PORT>")
                    .with(Role::Plain, format!("`: {reason}"));
                return Err(root_error(kind, headline, schema, ctx).build(ctx));
            }
        },
    };

    let show = text(globals::SHOW)?;
    let completions = text(globals::COMPLETIONS)?;
    let commands: Vec<&str> = [
        (flag(globals::LIST), globals::LIST),
        (flag(globals::CHOOSE), globals::CHOOSE),
        (show.is_some(), globals::SHOW),
        (flag(globals::DUMP), globals::DUMP),
        (flag(globals::UI), globals::UI),
        (flag(globals::LSP), globals::LSP),
        (completions.is_some(), globals::COMPLETIONS),
        (flag(globals::INIT), globals::INIT),
    ]
    .into_iter()
    .filter_map(|(given, name)| given.then_some(name))
    .collect();
    if let [first, second, ..] = commands.as_slice() {
        let headline = Rich::plain("`")
            .with(Role::Invalid, format!("--{second}"))
            .with(Role::Plain, "` cannot be used with `")
            .with(Role::Invalid, format!("--{first}"))
            .with(Role::Plain, "`");
        return Err(root_error(CliErrorKind::Usage, headline, schema, ctx).build(ctx));
    }
    for (given, name) in [(port.is_some(), globals::PORT), (flag(globals::NO_OPEN), globals::NO_OPEN)] {
        if given && !flag(globals::UI) {
            let headline = Rich::plain("`")
                .with(Role::Invalid, format!("--{name}"))
                .with(Role::Plain, "` can only be used together with `")
                .with(Role::Valid, "--ui")
                .with(Role::Plain, "`");
            return Err(root_error(CliErrorKind::Usage, headline, schema, ctx).build(ctx));
        }
    }
    let no_arguments = |command: &str| -> Result<(), CliError> {
        match rest.first() {
            None => Ok(()),
            Some(extra) => {
                let headline = Rich::plain("unexpected argument `")
                    .with(Role::Invalid, extra.to_string_lossy())
                    .with(Role::Plain, format!("` after `--{command}`"));
                let tip = markup(&format!("`--{command}` takes no recipe or module"), Role::Literal);
                Err(root_error(CliErrorKind::Usage, headline, schema, ctx).tip(tip).build(ctx))
            }
        }
    };

    if flag(globals::INIT) {
        no_arguments(globals::INIT)?;
        return Ok(Action::Init);
    }
    if flag(globals::LSP) {
        no_arguments(globals::LSP)?;
        return Ok(Action::Lsp);
    }
    if let Some(shell) = completions {
        no_arguments(globals::COMPLETIONS)?;
        if shell.parse::<Shell>().is_err() {
            return Err(unknown_shell(&shell, schema, ctx));
        }
        return Ok(Action::Completions(shell));
    }

    let Some(schema) = schema else {
        return Err(no_jigfile(ctx));
    };

    if flag(globals::LIST) {
        let module = list_target(schema, &rest, ctx)?;
        return Ok(Action::Print(help::render_list(module, ctx)));
    }
    if flag(globals::CHOOSE) {
        no_arguments(globals::CHOOSE)?;
        return Ok(Action::Choose { flags });
    }
    if flag(globals::DUMP) {
        no_arguments(globals::DUMP)?;
        return Ok(Action::Dump);
    }
    if let Some(first) = show {
        return show_target(schema, &first, &rest, ctx).map(Action::Show);
    }
    if flag(globals::UI) {
        no_arguments(globals::UI)?;
        return Ok(Action::Ui { port, open: !flag(globals::NO_OPEN) });
    }

    route(schema, &rest, flags, ctx)
}

// ---------------------------------------------------------------------------
// Clap commands
// ---------------------------------------------------------------------------

/// The hidden entry point completion scripts call back into. It is only
/// recognised as the very first argument and is not a clap option.
const COMPLETE: &str = "--complete";
const REST: &str = "@rest";
const HELP_LONG: &str = "@help";
const HELP_SHORT: &str = "@h";

fn base_command(name: String) -> Command {
    Command::new(name)
        .disable_help_flag(true)
        .disable_version_flag(true)
        .disable_help_subcommand(true)
        .args_override_self(true)
}

fn help_args() -> [Arg; 2] {
    [
        Arg::new(HELP_LONG).long(globals::HELP).action(ArgAction::SetTrue),
        Arg::new(HELP_SHORT).short('h').action(ArgAction::SetTrue),
    ]
}

/// jig's own options, without the trailing words.
fn global_options(name: String) -> Command {
    let mut cmd = base_command(name);
    for global in GLOBALS {
        if global.long == globals::HELP {
            cmd = cmd.args(help_args());
            continue;
        }
        let mut arg = Arg::new(global.long).long(global.long);
        if let Some(short) = global.short {
            arg = arg.short(short);
        }
        arg = match global.value {
            Some(value) => arg.value_name(value).action(ArgAction::Set).value_parser(clap::value_parser!(OsString)),
            None => arg.action(ArgAction::SetTrue),
        };
        cmd = cmd.arg(arg);
    }
    cmd
}

/// The parser for stage one: global options, then everything from the
/// first non-option word onwards, untouched.
fn global_command() -> Command {
    global_options("jig".to_string())
        .no_binary_name(true)
        .arg(Arg::new(REST).num_args(0..).trailing_var_arg(true).value_parser(clap::value_parser!(OsString)))
}

/// The id of the `--no-<name>` companion of a negatable flag, unless the
/// recipe has a parameter of that name itself.
pub(crate) fn negation_id(recipe: &RecipeSchema, p: &ParamSchema) -> Option<String> {
    let id = format!("no-{}", p.name);
    (p.negatable && p.is_flag() && recipe.param(&id).is_none()).then_some(id)
}

/// The parser for one recipe's arguments. Nothing is marked required and
/// no value is validated: [`bind`] does both.
fn recipe_command(recipe: &RecipeSchema) -> Command {
    let mut cmd = base_command(recipe.name.clone()).args(help_args());
    // `help` and `h` are reserved by the language; guard anyway so that a
    // malformed schema cannot make clap panic on duplicate names.
    let mut names: BTreeSet<&str> = BTreeSet::from([globals::HELP]);
    let mut shorts: BTreeSet<char> = BTreeSet::from(['h']);
    let mut index = 0;
    for p in &recipe.params {
        if !names.insert(p.name.as_str()) {
            continue;
        }
        let numeric = matches!(p.ty.item(), Type::Int { .. } | Type::Float { .. });
        // A secret is taken as given even when it starts with `-` (keys and
        // tokens do): refusing it would mean echoing it in the complaint.
        let secret = p.ty.is_secret() && !p.is_flag();
        let mut arg = Arg::new(p.name.clone()).allow_negative_numbers(numeric).allow_hyphen_values(secret);
        if p.is_positional() {
            index += 1;
            arg = arg.index(index).value_name(p.name.to_uppercase());
            arg = if p.ty.is_list() { arg.action(ArgAction::Append).num_args(0..) } else { arg.action(ArgAction::Set) };
        } else {
            arg = arg.long(p.name.clone());
            if let Some(short) = p.short().filter(|s| shorts.insert(*s)) {
                arg = arg.short(short);
            }
            arg = if p.is_flag() {
                flag_arg(arg)
            } else if p.ty.is_list() {
                arg.value_name(help::value_name(p)).action(ArgAction::Append)
            } else {
                arg.value_name(help::value_name(p)).action(ArgAction::Set)
            };
            if let Some(negation) = negation_id(recipe, p) {
                arg = arg.overrides_with(negation);
            }
        }
        cmd = cmd.arg(arg);
    }
    for p in &recipe.params {
        if let Some(negation) = negation_id(recipe, p) {
            cmd =
                cmd.arg(flag_arg(Arg::new(negation.clone()).long(negation)).overrides_with(p.name.clone()).hide(true));
        }
    }
    cmd
}

/// A flag: `--name`, `--name=true` or `--name=false`.
fn flag_arg(arg: Arg) -> Arg {
    arg.action(ArgAction::Set).num_args(0..=1).require_equals(true).default_missing_value("true")
}

/// The whole command tree as one clap [`Command`]: global options at the
/// root, modules as nested subcommands, recipes as leaves with their
/// aliases, private items hidden.
///
/// [`parse`] does not use this (it builds only the parser it needs); it
/// exists for tools that want the complete tree, such as completion
/// generators.
pub fn clap_command(schema: Option<&Schema>) -> Command {
    fn module_command(cmd: Command, module: &ModuleSchema) -> Command {
        let recipes = module.recipes.iter().map(|recipe| {
            let mut sub = recipe_command(recipe)
                .visible_aliases(recipe.aliases.clone())
                .aliases(recipe.hidden_aliases.clone())
                .hide(recipe.private);
            if let Some(summary) = recipe.summary() {
                sub = sub.about(summary.to_string());
            }
            sub
        });
        let modules = module.modules.iter().map(|child| {
            let mut sub = base_command(child.name.clone()).args(help_args()).hide(child.private);
            if let Some(summary) = child.summary() {
                sub = sub.about(summary.to_string());
            }
            module_command(sub, child)
        });
        cmd.subcommands(recipes).subcommands(modules)
    }
    let root = global_options("jig".to_string());
    match schema {
        Some(schema) => module_command(root, &schema.root),
        None => root,
    }
}

// ---------------------------------------------------------------------------
// Routing
// ---------------------------------------------------------------------------

/// Walk `rest` through the modules to a recipe and parse its arguments.
fn route(schema: &Schema, rest: &[OsString], flags: RunFlags, ctx: &Context) -> Result<Action, CliError> {
    let mut module = &schema.root;
    for (i, word) in rest.iter().enumerate() {
        let name = word.to_string_lossy();
        match name.as_ref() {
            "-h" => return Ok(Action::Print(help::render_module_help(module, false, ctx))),
            "--help" => return Ok(Action::Print(help::render_module_help(module, true, ctx))),
            _ => {}
        }
        if name.len() > 1 && name.starts_with('-') {
            return Err(option_before_recipe(module, &name, &rest[i..], ctx));
        }
        let parts = segments(&name);
        for (k, part) in parts.iter().enumerate() {
            if let Some(recipe) = module.recipe(part) {
                // Nothing can be inside a recipe: `build::x`.
                return match parts.get(k + 1) {
                    None => run_recipe(recipe, &rest[i + 1..], flags, ctx),
                    Some(_) => Err(unknown_recipe(schema, module, &name, ctx)),
                };
            }
            match module.module(part) {
                Some(child) => module = child,
                None => return Err(unknown_recipe(schema, module, part, ctx)),
            }
        }
    }
    match module.default() {
        Some(recipe) => run_recipe(recipe, &[], flags, ctx),
        None if module.path.is_empty() => Ok(Action::Print(help::render_root_help(Some(schema), false, ctx))),
        None => Ok(Action::Print(help::render_module_help(module, false, ctx))),
    }
}

/// The path segments one target word stands for. `db::migrate` is the same
/// as `db migrate`; a word without `::` is itself.
pub(crate) fn segments(word: &str) -> Vec<&str> {
    if word.contains("::") { word.split("::").filter(|s| !s.is_empty()).collect() } else { vec![word] }
}

/// The action for the recipe at `path` given no arguments, exactly as if
/// `jig <path...>` had been typed with `flags` before it: a run, or the
/// missing-arguments error that the prompt layer can resolve. This is how
/// the normal flow is re-entered after [`choose_recipe`](crate::choose_recipe).
pub fn parse_recipe(schema: &Schema, path: &[String], flags: RunFlags, ctx: &Context) -> Result<Action, CliError> {
    match schema.recipe(path) {
        Some(recipe) => run_recipe(recipe, &[], flags, ctx),
        None => {
            let (name, modules) = path.split_last().map_or(("", &[][..]), |(name, modules)| (name.as_str(), modules));
            Err(unknown_recipe(schema, schema.module(modules).unwrap_or(&schema.root), name, ctx))
        }
    }
}

/// A usage error for an argument that parsed but that the engine rejects
/// (a value outside a `choices(...)` list, a path that does not exist),
/// rendered like the errors [`parse`] itself reports for bad values.
///
/// `param` is the parameter's name, `message` the reason alone (for
/// example "`feature` is not one of the allowed values") and `help` an
/// optional suggestion, shown as a tip.
pub fn argument_error(
    recipe: &RecipeSchema,
    param: &str,
    message: &str,
    help: Option<&str>,
    ctx: &Context,
) -> CliError {
    argument_errors(recipe, &[(param.to_string(), message.to_string(), help.map(str::to_string))], ctx)
}

/// [`argument_error`] for several arguments at once, each given as
/// `(parameter name, message, optional help)`. One problem reads exactly
/// like [`argument_error`]; several are listed under one headline.
pub fn argument_errors(
    recipe: &RecipeSchema,
    problems: &[(String, String, Option<String>)],
    ctx: &Context,
) -> CliError {
    // How the parameter is written on the command line, or just its name
    // if the recipe has no such parameter.
    let form = |name: &str| match recipe.param(name) {
        Some(p) => help::param_form(p).recolor(Role::Invalid),
        None => Rich::of(Role::Invalid, name),
    };
    let kind = |name: &str, message: &str| CliErrorKind::InvalidValue {
        recipe: Some(recipe.path.clone()),
        param: name.to_string(),
        value: String::new(),
        reason: message.to_string(),
        suggestion: None,
    };
    match problems {
        [] => recipe_error_builder(CliErrorKind::Usage, Rich::plain("invalid arguments"), recipe, ctx).build(ctx),
        [(name, message, help)] => {
            let mut headline = Rich::plain("invalid value for `");
            headline.append(form(name));
            headline.push(Role::Plain, format!("`: {message}"));
            recipe_error_builder(kind(name, message), headline, recipe, ctx)
                .tip_if(help.as_deref().map(|h| markup(h, Role::Valid)))
                .build(ctx)
        }
        [(first, first_message, _), ..] => {
            let rows = problems
                .iter()
                .map(|(name, message, _)| Row { left: form(name), right: text::words(&markup(message, Role::Plain)) })
                .collect();
            let headline = Rich::plain(format!("{} arguments are not valid:", problems.len()));
            let mut builder = recipe_error_builder(kind(first, first_message), headline, recipe, ctx).rows(rows);
            for (name, _, help) in problems {
                if let Some(help) = help {
                    let mut tip = Rich::plain("for `");
                    tip.append(form(name).recolor(Role::Plain));
                    tip.push(Role::Plain, "`: ");
                    tip.append(markup(help, Role::Valid));
                    builder = builder.tip(tip);
                }
            }
            builder.build(ctx)
        }
    }
}

/// `--help` given among the global options, possibly followed by the path
/// of what to describe.
fn help_for(schema: Option<&Schema>, rest: &[OsString], long: bool, ctx: &Context) -> Result<Action, CliError> {
    if rest.is_empty() {
        return Ok(Action::Print(help::render_root_help(schema, long, ctx)));
    }
    let Some(schema) = schema else {
        return Err(no_jigfile(ctx));
    };
    let mut module = &schema.root;
    for word in rest {
        let name = word.to_string_lossy();
        if name.starts_with('-') {
            break;
        }
        for part in segments(&name) {
            if let Some(recipe) = module.recipe(part) {
                return Ok(Action::Print(help::render_recipe_help(recipe, long, ctx)));
            }
            match module.module(part) {
                Some(child) => module = child,
                None => return Err(unknown_recipe(schema, module, part, ctx)),
            }
        }
    }
    Ok(Action::Print(help::render_module_help(module, long, ctx)))
}

/// The module named by the words after `--list`.
fn list_target<'a>(schema: &'a Schema, rest: &[OsString], ctx: &Context) -> Result<&'a ModuleSchema, CliError> {
    let mut module = &schema.root;
    let words: Vec<String> = rest.iter().map(|w| w.to_string_lossy().into_owned()).collect();
    for name in words.iter().flat_map(|w| segments(w)) {
        match module.module(name) {
            Some(child) => module = child,
            None if module.recipe(name).is_some() => {
                let headline = Rich::plain("`")
                    .with(Role::Invalid, name)
                    .with(Role::Plain, "` is a recipe; `--list` takes a module");
                let mut command = vec![ctx.program.clone()];
                command.extend(module.path.iter().cloned());
                command.push(name.to_string());
                let tip = markup(&format!("for a recipe's help, run `{} --help`", command.join(" ")), Role::Literal);
                return Err(module_error(CliErrorKind::Usage, headline, module, ctx).tip(tip).build(ctx));
            }
            None => {
                let modules = module.modules.iter().filter(|m| !m.private).map(|m| m.name.as_str());
                let suggestions = suggest::similar(name, modules, 3);
                let headline = unknown_headline("module", name, module);
                let tip = match suggestions.as_slice() {
                    [] => None,
                    [one] => Some(markup(&format!("a similar module exists: `{one}`"), Role::Valid)),
                    many => Some(markup(&format!("similar modules exist: {}", code_list(many)), Role::Valid)),
                };
                let kind =
                    CliErrorKind::UnknownRecipe { module: module.path.clone(), name: name.to_string(), suggestions };
                return Err(module_error(kind, headline, module, ctx).tip_if(tip).build(ctx));
            }
        }
    }
    Ok(module)
}

/// The canonical path of the recipe named by `--show <first> [rest...]`.
/// Path segments may be separated by `::`, `/` or spaces.
fn show_target(schema: &Schema, first: &str, rest: &[OsString], ctx: &Context) -> Result<Vec<String>, CliError> {
    let rest: Vec<String> = rest.iter().map(|w| w.to_string_lossy().into_owned()).collect();
    let words = std::iter::once(first).chain(rest.iter().map(String::as_str));
    let segments: Vec<&str> =
        words.flat_map(|w| w.split("::")).flat_map(|w| w.split(['/', ' '])).filter(|s| !s.is_empty()).collect();
    let mut module = &schema.root;
    for (i, name) in segments.iter().enumerate() {
        if let Some(recipe) = module.recipe(name) {
            return match segments.get(i + 1) {
                None => Ok(recipe.path.clone()),
                Some(extra) => {
                    let headline = Rich::plain("unexpected argument `")
                        .with(Role::Invalid, *extra)
                        .with(Role::Plain, "` after `--show`");
                    let tip = markup("`--show` prints the source of one recipe", Role::Literal);
                    Err(root_error(CliErrorKind::Usage, headline, Some(schema), ctx).tip(tip).build(ctx))
                }
            };
        }
        match module.module(name) {
            Some(child) => module = child,
            None => return Err(unknown_recipe(schema, module, name, ctx)),
        }
    }
    let shown = if module.path.is_empty() { first.to_string() } else { module.path.join(" ") };
    let headline =
        Rich::plain("`").with(Role::Invalid, shown).with(Role::Plain, "` is a module; `--show` takes a recipe");
    Err(module_error(CliErrorKind::Usage, headline, module, ctx).build(ctx))
}

// ---------------------------------------------------------------------------
// Recipe arguments
// ---------------------------------------------------------------------------

/// Parse a recipe's arguments and produce the action for it.
fn run_recipe(recipe: &RecipeSchema, args: &[OsString], flags: RunFlags, ctx: &Context) -> Result<Action, CliError> {
    let matches = match recipe_command(recipe).no_binary_name(true).try_get_matches_from(args) {
        Ok(matches) => matches,
        Err(err) => {
            // `jig deploy --bogus --help` should still get help.
            return match help_requested(args) {
                Some(long) => Ok(Action::Print(help::render_recipe_help(recipe, long, ctx))),
                None => Err(recipe_error(&err, recipe, args, ctx)),
            };
        }
    };
    let help_long = matches.get_flag(HELP_LONG);
    if help_long || matches.get_flag(HELP_SHORT) {
        return Ok(Action::Print(help::render_recipe_help(recipe, help_long, ctx)));
    }

    let invocation = Invocation { recipe: recipe.path.clone(), args: bind(recipe, &matches, ctx)? };
    let missing: Vec<&ParamSchema> =
        recipe.params.iter().filter(|p| p.required && !invocation.args.contains_key(&p.name)).collect();
    if missing.is_empty() {
        return Ok(Action::Run { invocation, flags });
    }

    let rows = missing
        .iter()
        .map(|p| Row {
            left: help::param_form(p),
            right: p
                .doc
                .as_deref()
                .and_then(|d| d.lines().next())
                .map(|d| text::prose(d, Role::Dim))
                .unwrap_or_default(),
        })
        .collect();
    let headline = if missing.len() == 1 {
        "a required argument was not provided:"
    } else {
        "the following required arguments were not provided:"
    };
    let kind = CliErrorKind::MissingArguments {
        recipe: recipe.path.clone(),
        missing: missing.iter().map(|p| p.name.clone()).collect(),
        invocation,
        flags,
    };
    Err(recipe_error_builder(kind, Rich::plain(headline), recipe, ctx).rows(rows).build(ctx))
}

/// `-h` or `--help` as a word of its own before any `--`. Used when
/// parsing failed, so that asking for help beats the error.
fn help_requested<'a>(args: impl IntoIterator<Item = &'a OsString>) -> Option<bool> {
    args.into_iter().take_while(|a| a.as_os_str() != "--").find_map(|a| match a.to_str() {
        Some("--help") => Some(true),
        Some("-h") => Some(false),
        _ => None,
    })
}

/// Convert what clap matched into typed values, keyed by parameter name.
/// Only parameters that were actually supplied appear in the result.
fn bind(recipe: &RecipeSchema, matches: &ArgMatches, ctx: &Context) -> Result<BTreeMap<String, Value>, CliError> {
    let raw = |id: &str| -> Vec<&String> {
        matches.try_get_many::<String>(id).ok().flatten().map(|values| values.collect()).unwrap_or_default()
    };
    let invalid = |p: &ParamSchema, value: &str, reason: String| -> CliError {
        let suggestion = match p.ty.item() {
            Type::Enum { values } => suggest::closest(value, values.iter().map(String::as_str)),
            _ => None,
        };
        let mut headline = Rich::plain("invalid value for `");
        headline.append(help::param_form(p).recolor(Role::Invalid));
        headline.push(Role::Plain, format!("`: {reason}"));
        let kind = CliErrorKind::InvalidValue {
            recipe: Some(recipe.path.clone()),
            param: p.name.clone(),
            // A secret is never echoed, not even a rejected one.
            value: if p.ty.is_secret() { String::new() } else { value.to_string() },
            reason,
            suggestion: suggestion.clone(),
        };
        recipe_error_builder(kind, headline, recipe, ctx).tip_if(suggestion.map(|s| did_you_mean(&s))).build(ctx)
    };

    let mut args = BTreeMap::new();
    for p in &recipe.params {
        if p.is_flag() {
            let negated = negation_id(recipe, p).and_then(|id| raw(&id).last().map(|v| v.to_string()));
            let (value, negate) = match (raw(&p.name).last(), negated) {
                (Some(value), _) => (value.to_string(), false),
                (None, Some(value)) => (value, true),
                (None, None) => continue,
            };
            match Type::Bool.parse(&value) {
                Ok(Value::Bool(b)) => args.insert(p.name.clone(), Value::Bool(b != negate)),
                Ok(other) => args.insert(p.name.clone(), other),
                Err(reason) => return Err(invalid(p, &value, reason)),
            };
            continue;
        }
        let values = raw(&p.name);
        if values.is_empty() {
            continue;
        }
        let mut parsed = Vec::with_capacity(values.len());
        for value in &values {
            parsed.push(p.ty.parse(value).map_err(|reason| invalid(p, value, reason))?);
        }
        let value = if p.ty.is_list() { Value::List(parsed) } else { parsed.pop().unwrap_or(Value::List(Vec::new())) };
        args.insert(p.name.clone(), value);
    }
    Ok(args)
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

fn command_of(ctx: &Context, path: &[String]) -> String {
    std::iter::once(ctx.program.as_str()).chain(path.iter().map(String::as_str)).collect::<Vec<_>>().join(" ")
}

/// `` `a`, `b` `` for tips.
fn code_list(items: &[String]) -> String {
    items.iter().map(|s| format!("`{s}`")).collect::<Vec<_>>().join(", ")
}

pub(crate) fn did_you_mean(suggestion: &str) -> Rich {
    markup(&format!("did you mean `{suggestion}`?"), Role::Valid)
}

/// An error about jig's own options.
pub(crate) fn root_error(kind: CliErrorKind, headline: Rich, schema: Option<&Schema>, ctx: &Context) -> ErrorBuilder {
    ErrorBuilder::new(kind, headline).usage(help::root_usage(ctx, schema.map(|s| &s.root)), ctx.program.clone())
}

/// An error while looking for a recipe in `module`.
fn module_error(kind: CliErrorKind, headline: Rich, module: &ModuleSchema, ctx: &Context) -> ErrorBuilder {
    ErrorBuilder::new(kind, headline).usage(help::module_usage(ctx, module), command_of(ctx, &module.path))
}

/// An error in a recipe's arguments.
fn recipe_error_builder(kind: CliErrorKind, headline: Rich, recipe: &RecipeSchema, ctx: &Context) -> ErrorBuilder {
    ErrorBuilder::new(kind, headline).usage(vec![help::recipe_usage(ctx, recipe)], command_of(ctx, &recipe.path))
}

fn no_jigfile(ctx: &Context) -> CliError {
    let tip = markup(&format!("run `{} --init` to create one, or point at one with ", ctx.program), Role::Literal)
        .with(Role::Plain, "`")
        .with(Role::Literal, "--file")
        .with(Role::Plain, " ")
        .with(Role::Placeholder, "<PATH>")
        .with(Role::Plain, "`");
    ErrorBuilder::new(
        CliErrorKind::NoJigfile,
        Rich::plain("no jigfile found in this directory or any parent directory"),
    )
    .tip(tip)
    .build(ctx)
}

fn unknown_headline(what: &str, name: &str, module: &ModuleSchema) -> Rich {
    let mut headline = Rich::plain(format!("unknown {what} `")).with(Role::Invalid, name).with(Role::Plain, "`");
    if !module.path.is_empty() {
        headline.push(Role::Plain, format!(" in module `{}`", module.path.join(" ")));
    }
    headline
}

/// No recipe or module called `name` in `module`.
fn unknown_recipe(schema: &Schema, module: &ModuleSchema, name: &str, ctx: &Context) -> CliError {
    let show_private = name.starts_with('_');
    let recipes = module.recipes.iter().filter(|r| !r.private || show_private);
    // Hidden aliases are suggested on the same terms as private recipes.
    let names = recipes.flat_map(|r| {
        let hidden = r.hidden_aliases.iter().filter(move |_| show_private);
        std::iter::once(&r.name).chain(&r.aliases).chain(hidden).map(String::as_str)
    });
    let modules = module.modules.iter().filter(|m| !m.private).map(|m| m.name.as_str());
    let suggestions = suggest::similar(name, names.chain(modules), 3);

    let mut builder = module_error(
        CliErrorKind::UnknownRecipe {
            module: module.path.clone(),
            name: name.to_string(),
            suggestions: suggestions.clone(),
        },
        unknown_headline("recipe", name, module),
        module,
        ctx,
    );
    match suggestions.as_slice() {
        [] => {}
        [one] if module.module(one).is_some() => {
            builder = builder.tip(markup(&format!("a similar module exists: `{one}`"), Role::Valid));
        }
        [one] => builder = builder.tip(markup(&format!("a similar recipe exists: `{one}`"), Role::Valid)),
        many => builder = builder.tip(markup(&format!("similar recipes exist: {}", code_list(many)), Role::Valid)),
    }

    // The same name in another module is a likelier intent than a typo.
    let mut elsewhere: Vec<&RecipeSchema> = Vec::new();
    fn find<'a>(m: &'a ModuleSchema, name: &str, skip: &[String], out: &mut Vec<&'a RecipeSchema>) {
        if m.path != skip
            && !m.private
            && let Some(recipe) = m.recipe(name).filter(|r| !r.private)
        {
            out.push(recipe);
        }
        m.modules.iter().for_each(|child| find(child, name, skip, out));
    }
    find(&schema.root, name, &module.path, &mut elsewhere);
    for recipe in elsewhere.iter().take(2) {
        let owner = recipe.path.split_last().map_or(&[][..], |(_, owner)| owner);
        let place =
            if owner.is_empty() { "the root module".to_string() } else { format!("module `{}`", owner.join(" ")) };
        let command = command_of(ctx, &recipe.path);
        builder = builder.tip(markup(&format!("{place} has a recipe `{name}`: try `{command}`"), Role::Valid));
    }
    if suggestions.is_empty() && elsewhere.is_empty() {
        builder = builder.tip(markup(&format!("run `{} --list` to see every recipe", ctx.program), Role::Literal));
    }
    builder.build(ctx)
}

/// An option where a recipe name was expected, after a module name.
fn option_before_recipe(module: &ModuleSchema, option: &str, words: &[OsString], ctx: &Context) -> CliError {
    let module_name = module.path.join(" ");
    let headline = Rich::plain("unexpected option `")
        .with(Role::Invalid, option)
        .with(Role::Plain, format!("` after module `{module_name}`; expected a recipe name"));
    let kind = CliErrorKind::UnknownOption { recipe: None, option: option.to_string(), suggestion: None };
    let mut builder = module_error(kind, headline, module, ctx);
    let flag = option.split('=').next().unwrap_or(option);
    if let Some(global) = globals::by_flag(option) {
        let mut words: Vec<String> = words.iter().map(|w| w.to_string_lossy().into_owned()).collect();
        // Nothing secret among the arguments of the recipe named further on
        // may be repeated.
        let mut inner = module;
        let own = 1 + usize::from(global.value.is_some() && !option.contains('='));
        'words: for i in own.min(words.len())..words.len() {
            if words[i].starts_with('-') {
                continue;
            }
            for part in segments(&words[i]) {
                if let Some(recipe) = inner.recipe(part) {
                    let masked = without_secrets(recipe, &words[i + 1..]);
                    words.truncate(i + 1);
                    words.extend(masked);
                    break 'words;
                }
                match inner.module(part) {
                    Some(child) => inner = child,
                    None => break 'words,
                }
            }
        }
        let command = moved_in_front(ctx, &module.path, &words, option, global.value);
        builder = builder.tip(markup(
            &format!("`{flag}` is one of jig's own options and goes before the module name: `{command}`"),
            Role::Valid,
        ));
    }
    if let Some(recipe) = module.default().filter(|r| recipe_has_flag(r, flag)) {
        let command = format!("{} {flag}", command_of(ctx, &recipe.path));
        builder = builder.tip(markup(
            &format!("to pass options to the default recipe `{}`, name it: `{command}`", recipe.name),
            Role::Valid,
        ));
    }
    builder.build(ctx)
}

/// Longest corrected command line shown in a tip before it ends in `...`.
const MAX_SUGGESTED_COMMAND: usize = 64;

/// The command line as it should have been typed: the misplaced `option`
/// (one of the `words` after `path`) moved in front of `path`, together
/// with its value. With no value on the line, its placeholder stands in.
/// The other words follow as they were.
fn moved_in_front(ctx: &Context, path: &[String], words: &[String], option: &str, value_name: Option<&str>) -> String {
    let at = position_of(words, option);
    // As typed, which may be `--option=value`.
    let option = at.map_or(option, |i| words[i].as_str());
    let mut moved = vec![option.to_string()];
    let mut taken: Vec<usize> = at.into_iter().collect();
    if let Some(name) = value_name.filter(|_| !option.contains('=')) {
        match at.map(|i| i + 1).and_then(|i| words.get(i).map(|w| (i, w))).filter(|(_, w)| !w.starts_with('-')) {
            Some((i, value)) => {
                moved.push(shell_word(value));
                taken.push(i);
            }
            None => moved.push(format!("<{name}>")),
        }
    }
    let mut line =
        std::iter::once(ctx.program.clone()).chain(moved).chain(path.iter().cloned()).collect::<Vec<_>>().join(" ");
    for (_, word) in words.iter().enumerate().filter(|(i, _)| !taken.contains(i)) {
        let word = if word.contains(SECRET) { word.clone() } else { shell_word(word) };
        if text::width(&line) + 1 + text::width(&word) > MAX_SUGGESTED_COMMAND {
            line.push_str(" ...");
            break;
        }
        line.push(' ');
        line.push_str(&word);
    }
    line
}

/// What is printed where a secret, or what may be one, would have been.
const SECRET: &str = "<SECRET>";

/// Whether `word` reads as an option's name as jig writes them (`--dry-run`,
/// `-n`) rather than as some value that happens to start with a dash.
fn is_option_name(word: &str) -> bool {
    let name = |text: &str| {
        text.starts_with(|c: char| c.is_ascii_lowercase())
            && text.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    };
    match word.strip_prefix("--") {
        Some(long) => name(long),
        None => word.strip_prefix('-').is_some_and(|short| short.len() == 1 && name(short)),
    }
}

/// A recipe's arguments as they may be repeated in a message: every word
/// that is, or may have been meant as, the value of a secret parameter is
/// replaced by `<SECRET>`.
///
/// That is the word after a secret option, the value attached to one, a
/// positional in a secret parameter's place and, since a secret may start
/// with a dash, any dash word that is neither an option of the recipe nor
/// one of jig's. A recipe without secret parameters is left alone.
fn without_secrets(recipe: &RecipeSchema, words: &[String]) -> Vec<String> {
    if !recipe.params.iter().any(|p| p.ty.is_secret()) {
        return words.to_vec();
    }
    let positionals: Vec<&ParamSchema> = recipe.positionals().collect();
    let secret_at = |index: usize| {
        positionals.get(index).or(positionals.last().filter(|p| p.ty.is_list())).is_some_and(|p| p.ty.is_secret())
    };
    let mut out = Vec::with_capacity(words.len());
    // What the next word is the value of: a recipe option, or one of jig's.
    let mut pending: Option<bool> = None;
    let mut position = 0;
    let mut after_dashes = false;
    for word in words {
        if let Some(secret) = pending.take() {
            out.push(if secret { SECRET.to_string() } else { word.clone() });
        } else if after_dashes || !(word.len() > 1 && word.starts_with('-')) || is_negative_number(word) {
            out.push(if secret_at(position) { SECRET.to_string() } else { word.clone() });
            position += 1;
        } else if word == "--" {
            after_dashes = true;
            out.push(word.clone());
        } else if let Some(long) = word.strip_prefix("--") {
            let (name, attached) = long.split_once('=').map_or((long, false), |(name, _)| (name, true));
            match (recipe_option(recipe, &format!("--{name}")), globals::by_long(name)) {
                (Some(p), _) if attached && p.ty.is_secret() => out.push(format!("--{name}={SECRET}")),
                (Some(p), _) => {
                    pending = (!attached && !p.is_flag()).then(|| p.ty.is_secret());
                    out.push(word.clone());
                }
                // One of jig's flags with something attached that it does not take.
                (None, Some(global)) if attached && global.value.is_none() => out.push(format!("--{name}={SECRET}")),
                (None, Some(global)) => {
                    pending = (!attached && global.value.is_some()).then_some(false);
                    out.push(word.clone());
                }
                (None, None) => out.push(SECRET.to_string()),
            }
        } else {
            // A cluster of short options, the last of which may take a value.
            let cluster = &word[1..];
            let mut shown = String::from("-");
            let mut known = true;
            for (at, short) in cluster.char_indices() {
                let rest = &cluster[at + short.len_utf8()..];
                let own = recipe.options().find(|p| p.short() == Some(short));
                let takes_value = match (own, globals::by_short(short)) {
                    (Some(p), _) => (!p.is_flag()).then(|| p.ty.is_secret()),
                    (None, Some(global)) => global.value.is_some().then_some(false),
                    (None, None) => {
                        known = false;
                        break;
                    }
                };
                shown.push(short);
                if let Some(secret) = takes_value {
                    match rest {
                        "" => pending = Some(secret),
                        rest if secret => {
                            shown.push_str(&format!("{}{SECRET}", if rest.starts_with('=') { "=" } else { "" }))
                        }
                        rest => shown.push_str(rest),
                    }
                    break;
                }
            }
            out.push(if known { shown } else { SECRET.to_string() });
        }
    }
    out
}

/// Where `option` is among `words`, whether typed bare or as `--option=value`.
fn position_of(words: &[String], option: &str) -> Option<usize> {
    let bare = option.split('=').next().unwrap_or(option);
    words.iter().position(|w| w == option || w.strip_prefix(bare).is_some_and(|rest| rest.starts_with('=')))
}

/// `--option value` as it should be typed after a recipe's name: with the
/// value that followed it among `words`, or its placeholder.
fn with_its_value(p: &ParamSchema, option: &str, words: &[OsString], stop_at: &str) -> String {
    let words: Vec<String> = words.iter().map(|w| w.to_string_lossy().into_owned()).collect();
    let at = position_of(&words, option);
    let option = at.map_or(option, |i| words[i].as_str());
    if p.ty.is_secret() {
        // Whatever followed it is not repeated.
        let (bare, attached) = option.split_once('=').map_or((option, false), |(bare, _)| (bare, true));
        return format!("{bare}{}{SECRET}", if attached { "=" } else { " " });
    }
    if p.is_flag() || option.contains('=') {
        return option.to_string();
    }
    let next = at.and_then(|i| words.get(i + 1));
    match next.filter(|w| !w.starts_with('-') && *w != stop_at) {
        Some(value) => format!("{option} {}", shell_word(value)),
        None => format!("{option} <{}>", help::value_name(p)),
    }
}

/// The option of `recipe` that `flag` (`--long` or `-s`, as typed) names.
fn recipe_option<'a>(recipe: &'a RecipeSchema, flag: &str) -> Option<&'a ParamSchema> {
    recipe.options().find(|p| match flag.strip_prefix("--") {
        Some(long) => p.name == long || negation_id(recipe, p).as_deref() == Some(long),
        None => flag.strip_prefix('-').and_then(|s| s.chars().next()).is_some_and(|s| p.short() == Some(s)),
    })
}

/// Whether `flag` (`--long` or `-s`, as typed) is an option of `recipe`.
fn recipe_has_flag(recipe: &RecipeSchema, flag: &str) -> bool {
    recipe_option(recipe, flag).is_some()
}

fn context_string(err: &clap::Error, kind: ContextKind) -> Option<String> {
    match err.get(kind) {
        Some(ContextValue::String(s)) => Some(s.clone()),
        _ => None,
    }
}

/// Clap's own headline, for the error kinds jig has no wording for.
fn clap_headline(err: &clap::Error) -> Rich {
    let rendered = err.to_string();
    let first = rendered.lines().next().unwrap_or("invalid arguments");
    Rich::plain(first.strip_prefix("error: ").unwrap_or(first))
}

/// Looks like a negative number rather than a cluster of short options.
fn is_negative_number(arg: &str) -> bool {
    arg.starts_with('-') && arg[1..].starts_with(|c: char| c.is_ascii_digit() || c == '.') && arg.parse::<f64>().is_ok()
}

fn pass_as_value_tip(arg: &str) -> Rich {
    markup(&format!("to pass `{arg}` as a value, put it after `--`: `-- {arg}`"), Role::Valid)
}

/// An error from the global-options parser.
fn global_error(err: &clap::Error, args: &[OsString], schema: Option<&Schema>, ctx: &Context) -> CliError {
    let arg = context_string(err, ContextKind::InvalidArg).unwrap_or_default();
    match err.kind() {
        ErrorKind::UnknownArgument => {
            let flag = arg.split('=').next().unwrap_or(&arg).to_string();
            let longs: Vec<String> = GLOBALS.iter().map(|g| format!("--{}", g.long)).collect();
            let suggestion =
                if flag.starts_with("--") { suggest::closest(&flag, longs.iter().map(String::as_str)) } else { None };
            let kind =
                CliErrorKind::UnknownOption { recipe: None, option: flag.clone(), suggestion: suggestion.clone() };
            let headline = offending(&format!("unknown option `{flag}`"));
            let mut builder = root_error(kind, headline, schema, ctx);
            if let Some(suggestion) = &suggestion {
                builder = builder.tip(markup(&format!("a similar option exists: `{suggestion}`"), Role::Valid));
            }
            // An option of the recipe named later on the line, or of the default recipe.
            if let Some(root) = schema.map(|s| &s.root) {
                // The recipe named further along the line, through any modules.
                let mut module = root;
                let mut named = None;
                for part in args.iter().filter_map(|a| a.to_str()).filter(|a| !a.starts_with('-')).flat_map(segments) {
                    if let Some(recipe) = module.recipe(part) {
                        named = Some(recipe);
                        break;
                    }
                    // Anything else is skipped: it may be the option's value.
                    if let Some(child) = module.module(part) {
                        module = child;
                    }
                }
                let similar = named.filter(|_| flag.starts_with("--")).and_then(|r| {
                    let longs: Vec<String> = r.options().map(|p| format!("--{}", p.name)).collect();
                    suggest::closest(&flag, longs.iter().map(String::as_str)).map(|option| (r, option))
                });
                if let Some((recipe, p)) = named.and_then(|r| recipe_option(r, &flag).map(|p| (r, p))) {
                    let option = with_its_value(p, &arg, args, &recipe.name);
                    let command = format!("{} {option}", command_of(ctx, &recipe.path));
                    builder = builder.tip(markup(
                        &format!("`{flag}` is an option of `{}` and goes after its name: `{command}`", recipe.name),
                        Role::Valid,
                    ));
                } else if let Some((recipe, option)) = similar {
                    let command = format!("{} {option}", command_of(ctx, &recipe.path));
                    builder = builder.tip(markup(
                        &format!("`{}` has a similar option, which goes after its name: `{command}`", recipe.name),
                        Role::Valid,
                    ));
                } else if let Some((recipe, p)) = root.default().and_then(|r| recipe_option(r, &flag).map(|p| (r, p))) {
                    let option = with_its_value(p, &arg, args, "");
                    let command = format!("{} {option}", command_of(ctx, &recipe.path));
                    builder = builder.tip(markup(
                        &format!("to pass options to the default recipe `{}`, name it: `{command}`", recipe.name),
                        Role::Valid,
                    ));
                } else if suggestion.is_none() {
                    builder = builder.tip(Rich::plain("a recipe's own options go after the recipe name"));
                }
            }
            builder.build(ctx)
        }
        ErrorKind::InvalidValue => {
            let name = arg.trim_start_matches('-').split(' ').next().unwrap_or("").to_string();
            let headline = Rich::plain("a value is required for `")
                .with(Role::Invalid, arg.as_str())
                .with(Role::Plain, "` but none was supplied");
            root_error(CliErrorKind::MissingValue { recipe: None, param: name }, headline, schema, ctx).build(ctx)
        }
        ErrorKind::TooManyValues => {
            let headline = offending(&format!("`{arg}` does not take a value"));
            root_error(CliErrorKind::Usage, headline, schema, ctx).build(ctx)
        }
        _ => root_error(CliErrorKind::Usage, clap_headline(err), schema, ctx).build(ctx),
    }
}

/// The value-taking option of `recipe` that the word before `arg` names, if
/// any: `arg` was probably meant as its value.
fn option_before<'a>(recipe: &'a RecipeSchema, args: &'a [OsString], arg: &str) -> Option<(&'a str, &'a ParamSchema)> {
    let at = args.iter().position(|a| a.to_str() == Some(arg))?;
    let previous = args.get(at.checked_sub(1)?)?.to_str()?;
    let param = recipe.options().find(|p| {
        previous.strip_prefix("--") == Some(p.name.as_str())
            || p.short().is_some_and(|s| previous.strip_prefix('-') == Some(s.to_string().as_str()))
    })?;
    Some((previous, param))
}

/// An error from a recipe's parser.
fn recipe_error(err: &clap::Error, recipe: &RecipeSchema, args: &[OsString], ctx: &Context) -> CliError {
    let arg = context_string(err, ContextKind::InvalidArg).unwrap_or_default();
    let path = Some(recipe.path.clone());
    // A recipe that takes a secret may have been given one in the wrong
    // place. Words are then repeated only if they cannot be it: an option
    // that exists, spelt out on its own, or a positional where the recipe
    // has no secret positional. Everything else is shown as `<SECRET>`.
    let has_secret = recipe.params.iter().any(|p| p.ty.is_secret());
    let secret_positional = recipe.positionals().any(|p| p.ty.is_secret());
    let is_known_option = |word: &str| {
        let flag = word.split('=').next().unwrap_or(word);
        (flag.starts_with("--") || flag.chars().count() == 2)
            && (recipe_has_flag(recipe, flag) || globals::by_flag(flag).is_some())
    };
    let may_be_secret =
        |word: &str| has_secret && if word.starts_with('-') { !is_known_option(word) } else { secret_positional };
    let shown = |word: &str| if may_be_secret(word) { SECRET.to_string() } else { word.to_string() };
    // Clap names the first short option it does not know (`-x` of `-xyz`);
    // the word that was typed is what matters here.
    let typed = {
        let words = || args.iter().filter_map(|a| a.to_str());
        let short = arg.strip_prefix('-').filter(|rest| rest.chars().count() == 1 && *rest != "-");
        words()
            .find(|w| *w == arg)
            .or_else(|| {
                short.and_then(|c| words().find(|w| w.starts_with('-') && !w.starts_with("--") && w.contains(c)))
            })
            .unwrap_or(&arg)
            .to_string()
    };
    // `--tag -x`: the option's value looked like another option.
    let attach_tip =
        option_before(recipe, args, &typed).filter(|(_, p)| !p.is_flag() && !has_secret).map(|(option, _)| {
            markup(
                &format!("to give `{option}` a value that starts with `-`, attach it: `{option}={typed}`"),
                Role::Valid,
            )
        });
    let follows_option = option_before(recipe, args, &typed).filter(|(_, p)| !p.is_flag()).is_some();
    match err.kind() {
        ErrorKind::UnknownArgument if arg.starts_with('-') && follows_option => {
            let arg = typed.clone();
            let (option, p) = option_before(recipe, args, &arg).unzip();
            let name = p.map(|p| p.name.clone()).unwrap_or_default();
            let mut headline = Rich::plain("a value is required for `");
            if let Some(p) = p {
                headline.append(help::param_form(p).recolor(Role::Invalid));
            }
            headline.push(Role::Plain, format!("` but it is followed by `{}`", shown(&arg)));
            let attach_tip = attach_tip.or_else(|| {
                // Without repeating what followed.
                option.map(|option| {
                    markup(
                        &format!("to give `{option}` a value that starts with `-`, attach it: `{option}=...`"),
                        Role::Valid,
                    )
                })
            });
            recipe_error_builder(CliErrorKind::MissingValue { recipe: path, param: name }, headline, recipe, ctx)
                .tip_if(attach_tip)
                .build(ctx)
        }
        ErrorKind::UnknownArgument if is_negative_number(&arg) => {
            let kind = CliErrorKind::UnexpectedArgument { recipe: recipe.path.clone(), argument: shown(&arg) };
            let headline = offending(&format!("unexpected argument `{}`", shown(&arg)));
            let tip = (!may_be_secret(&arg)).then(|| pass_as_value_tip(&arg));
            recipe_error_builder(kind, headline, recipe, ctx).tip_if(tip).build(ctx)
        }
        // A dash word that is not an option may be a secret that starts
        // with a dash, given where it does not belong: say that it was not
        // understood and nothing about it. With a secret positional that
        // is any such word; otherwise one that does not even read as an
        // option's name.
        ErrorKind::UnknownArgument
            if has_secret && arg.len() > 1 && arg.starts_with('-') && {
                let flag = arg.split('=').next().unwrap_or(&arg);
                if secret_positional {
                    globals::by_flag(flag).is_none() || typed.split('=').next() != Some(flag)
                } else {
                    !is_option_name(flag)
                }
            } =>
        {
            // Not an option's name: say that much and no more.
            let kind = CliErrorKind::UnknownOption { recipe: path, option: SECRET.to_string(), suggestion: None };
            let headline = offending(&format!("unexpected argument `{SECRET}` for recipe `{}`", recipe.name));
            let tip = markup(
                "it starts with `-` and is not one of the recipe's options; it is not shown because the recipe \
                 takes a secret. Attach a value that starts with `-` to its option with `=`, or put it after `--`",
                Role::Literal,
            );
            recipe_error_builder(kind, headline, recipe, ctx).tip(tip).build(ctx)
        }
        ErrorKind::UnknownArgument if arg.len() > 1 && arg.starts_with('-') => {
            let flag = arg.split('=').next().unwrap_or(&arg).to_string();
            let mut longs: Vec<String> = recipe.options().map(|p| format!("--{}", p.name)).collect();
            longs.extend(recipe.options().filter_map(|p| negation_id(recipe, p)).map(|id| format!("--{id}")));
            longs.push("--help".to_string());
            let suggestion =
                if flag.starts_with("--") { suggest::closest(&flag, longs.iter().map(String::as_str)) } else { None };
            let kind =
                CliErrorKind::UnknownOption { recipe: path, option: flag.clone(), suggestion: suggestion.clone() };
            let headline = offending(&format!("unknown option `{flag}` for recipe `{}`", recipe.name));
            let mut builder = recipe_error_builder(kind, headline, recipe, ctx);
            if let Some(suggestion) = &suggestion {
                builder = builder.tip(markup(&format!("a similar option exists: `{suggestion}`"), Role::Valid));
            } else if let Some(global) = globals::by_flag(&flag) {
                let words: Vec<String> = args.iter().map(|w| w.to_string_lossy().into_owned()).collect();
                let command = moved_in_front(ctx, &recipe.path, &without_secrets(recipe, &words), &flag, global.value);
                builder = builder.tip(markup(
                    &format!("`{flag}` is one of jig's own options and goes before the recipe name: `{command}`"),
                    Role::Valid,
                ));
            } else if recipe.positionals().next().is_some() && !has_secret {
                builder = builder.tip(pass_as_value_tip(&arg));
            }
            builder.build(ctx)
        }
        ErrorKind::UnknownArgument => {
            let kind = CliErrorKind::UnexpectedArgument { recipe: recipe.path.clone(), argument: shown(&arg) };
            let headline = offending(&format!("unexpected argument `{}` for recipe `{}`", shown(&arg), recipe.name));
            let mut builder = recipe_error_builder(kind, headline, recipe, ctx);
            // `--flag false`: the value has to be attached.
            let flag = option_before(recipe, args, &arg)
                .filter(|(_, p)| p.is_flag() && matches!(arg.as_str(), "true" | "false"))
                .map(|(flag, _)| flag);
            if let Some(flag) = flag {
                builder = builder
                    .tip(markup(&format!("to give a flag a value, attach it with `=`: `{flag}={arg}`"), Role::Valid));
            } else {
                let count = recipe.positionals().count();
                let takes = match count {
                    0 => "no positional arguments".to_string(),
                    1 => "only one positional argument".to_string(),
                    n => format!("only {n} positional arguments"),
                };
                builder = builder.tip(markup(&format!("`{}` takes {takes}", recipe.name), Role::Literal));
            }
            builder.build(ctx)
        }
        ErrorKind::InvalidValue => {
            // Clap reports an option given without its value this way.
            let p = param_of(recipe, &arg);
            let name = p.map(|p| p.name.clone()).unwrap_or_else(|| arg.clone());
            let mut headline = Rich::plain("a value is required for `");
            match p {
                Some(p) => headline.append(help::param_form(p).recolor(Role::Invalid)),
                None => headline.push(Role::Invalid, arg.as_str()),
            }
            headline.push(Role::Plain, "` but none was supplied");
            let mut builder =
                recipe_error_builder(CliErrorKind::MissingValue { recipe: path, param: name }, headline, recipe, ctx);
            if let Some(Type::Enum { values }) = p.map(|p| p.ty.item()) {
                builder = builder.tip(markup(&format!("possible values: {}", code_list(values)), Role::Valid));
            }
            builder.build(ctx)
        }
        ErrorKind::TooManyValues => {
            let headline = offending(&format!("`{arg}` does not take a value"));
            recipe_error_builder(CliErrorKind::Usage, headline, recipe, ctx).build(ctx)
        }
        ErrorKind::InvalidUtf8 => {
            let headline = Rich::plain("an argument is not valid UTF-8");
            recipe_error_builder(CliErrorKind::Usage, headline, recipe, ctx).build(ctx)
        }
        // Clap's own wording may quote any word of the command line.
        _ if has_secret => {
            recipe_error_builder(CliErrorKind::Usage, Rich::plain("the arguments could not be understood"), recipe, ctx)
                .build(ctx)
        }
        _ => recipe_error_builder(CliErrorKind::Usage, clap_headline(err), recipe, ctx).build(ctx),
    }
}

/// The parameter clap means by `--long <VALUE>`, `-s <VALUE>` or `<NAME>`.
fn param_of<'a>(recipe: &'a RecipeSchema, shown: &str) -> Option<&'a ParamSchema> {
    let first = shown.split(' ').next().unwrap_or(shown);
    if let Some(long) = first.strip_prefix("--") {
        recipe.param(long)
    } else if let Some(short) = first.strip_prefix('-') {
        recipe.options().find(|p| p.short().map(String::from).as_deref() == Some(short))
    } else {
        let name = first.trim_matches(['<', '>', '[', ']', '.']);
        recipe.positionals().find(|p| p.name.to_uppercase() == name)
    }
}
