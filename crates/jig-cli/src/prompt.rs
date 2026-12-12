//! Asking a person at a terminal: prompts for missing arguments and the
//! recipe picker. Everything is drawn on stderr, so stdout stays clean for
//! the recipe.

use crate::args::negation_id;
use crate::complete::ChoiceResolver;
use crate::error::render_error;
use crate::style::{Context, Role};
use crate::term::{Console, Key, ScriptConsole, decode_key};
use crate::text::Rich;
use crate::widgets::{Choice, Confirm, Input, Select, View, run};
use crate::{RunFlags, help};
use jig_model::schema::{ModuleSchema, ParamSchema, RecipeSchema, Schema};
use jig_model::{Invocation, PathKind, Type, Value};
use std::io::IsTerminal;

/// How prompting for missing arguments ended.
#[derive(Clone, Debug, PartialEq)]
pub enum PromptOutcome {
    /// Every missing parameter was answered; this invocation is complete.
    Completed(Invocation),
    /// The person backed out (Esc, Ctrl-C, Ctrl-D). Nothing should run.
    Cancelled,
    /// There is nobody to ask: stdin or stderr is not a terminal, or `CI`
    /// is set. Report the original error instead.
    NotInteractive,
}

/// Whether jig may ask questions: stdin and stderr are both terminals, the
/// terminal is not `dumb`, and `CI` is not set.
pub fn is_interactive() -> bool {
    interactive(std::io::stdin().is_terminal(), std::io::stderr().is_terminal(), |name| std::env::var(name).ok())
}

fn interactive(stdin: bool, stderr: bool, env: impl Fn(&str) -> Option<String>) -> bool {
    let ci = env("CI").is_some_and(|v| !matches!(v.as_str(), "" | "0" | "false"));
    cfg!(unix) && stdin && stderr && !ci && env("TERM").is_none_or(|term| term != "dumb")
}

/// Ask for each of the `missing` parameters of `recipe`, in declaration
/// order, and return `invocation` with the answers added.
///
/// The question depends on the type: a filterable list for an enumeration
/// or `choices(...)` (looked up through `choices`), a multi-select for a
/// list of those, y/n for a bool, hidden input for a secret, and otherwise
/// a line that is checked with [`Type::parse`] and asked again until it
/// fits. A list is entered one value per line. Afterwards the equivalent
/// command line is shown, with secrets left out.
///
/// Returns [`PromptOutcome::NotInteractive`] without printing anything
/// when [`is_interactive`] is false.
pub fn prompt_missing(
    recipe: &RecipeSchema,
    invocation: Invocation,
    missing: &[String],
    choices: &ChoiceResolver,
    ctx: &Context,
) -> PromptOutcome {
    prompt_missing_with(recipe, invocation, missing, RunFlags::default(), choices, ctx)
}

/// [`prompt_missing`], knowing the global run flags, so that the command
/// line shown afterwards includes them (`jig --dry-run deploy prod`).
pub fn prompt_missing_with(
    recipe: &RecipeSchema,
    invocation: Invocation,
    missing: &[String],
    flags: RunFlags,
    choices: &ChoiceResolver,
    ctx: &Context,
) -> PromptOutcome {
    if !is_interactive() {
        return PromptOutcome::NotInteractive;
    }
    match open_console(ctx) {
        Some(mut console) => prompt_on(&mut *console, recipe, invocation, missing, flags, choices, ctx),
        None => PromptOutcome::NotInteractive,
    }
}

/// Let the person pick one of the public recipes from a list filtered by
/// typing. Returns its canonical path, or `None` if they cancelled. The
/// list is erased again either way.
///
/// When [`is_interactive`] is false this prints an error saying so and
/// returns `None`.
pub fn choose_recipe(schema: &Schema, ctx: &Context) -> Option<Vec<String>> {
    if recipe_choices(schema).is_empty() {
        eprint!("{}", render_error("this jigfile has no recipes to choose from", ctx));
        return None;
    }
    let console = if is_interactive() { open_console(ctx) } else { None };
    match console {
        Some(mut console) => choose_on(&mut *console, schema, ctx),
        None => {
            eprint!("{}", render_error("`--choose` needs a terminal to ask on; name the recipe instead", ctx));
            None
        }
    }
}

#[cfg(unix)]
fn open_console(ctx: &Context) -> Option<Box<dyn Console>> {
    crate::term::TtyConsole::open(ctx.err).map(|console| Box::new(console) as Box<dyn Console>)
}

#[cfg(not(unix))]
fn open_console(_ctx: &Context) -> Option<Box<dyn Console>> {
    None
}

// ---------------------------------------------------------------------------
// Missing arguments
// ---------------------------------------------------------------------------

fn prompt_on(
    console: &mut dyn Console,
    recipe: &RecipeSchema,
    mut invocation: Invocation,
    missing: &[String],
    flags: RunFlags,
    choices: &ChoiceResolver,
    ctx: &Context,
) -> PromptOutcome {
    let symbols = View { width: 0, height: 0, unicode: ctx.unicode }.symbols();
    for p in recipe.params.iter().filter(|p| missing.contains(&p.name)) {
        match ask(console, recipe, p, choices, ctx) {
            Some(value) => {
                let mut line =
                    Rich::of(Role::Valid, symbols.done).with(Role::Plain, " ").with(Role::Bold, p.name.as_str());
                line.push(Role::Plain, ": ");
                if p.ty.is_secret() {
                    line.push(Role::Dim, "(hidden)");
                } else {
                    line.push(Role::Plain, display(&value));
                }
                console.commit(&[line]);
                invocation.args.insert(p.name.clone(), value);
            }
            None => {
                console.commit(&[Rich::of(Role::Dim, format!("{} cancelled", symbols.failed))]);
                return PromptOutcome::Cancelled;
            }
        }
    }
    let command = equivalent_command(recipe, &invocation, flags, ctx);
    console.commit(&[Rich::of(Role::Dim, format!("{} {command}", symbols.step))]);
    PromptOutcome::Completed(invocation)
}

fn display(value: &Value) -> String {
    match value {
        Value::List(items) => items.iter().map(Value::to_string).collect::<Vec<_>>().join(", "),
        other => other.to_string(),
    }
}

/// `name  doc (hint)`: what is being asked for.
fn title(p: &ParamSchema) -> Rich {
    let mut title = Rich::of(Role::Bold, p.name.as_str());
    if let Some(doc) = p.doc.as_deref().and_then(|d| d.lines().next()).map(str::trim).filter(|d| !d.is_empty()) {
        title.push(Role::Plain, "  ");
        title.push(Role::Dim, doc);
    }
    if let Some(hint) = type_hint(p) {
        title.push(Role::Plain, " ");
        title.push(Role::Dim, format!("({hint})"));
    }
    title
}

/// What kind of value is wanted, in words. Nothing for plain text and for
/// types whose prompt speaks for itself (a list of choices, y/n).
fn type_hint(p: &ParamSchema) -> Option<String> {
    fn bounded<T: std::fmt::Debug>(what: &str, min: Option<T>, max: Option<T>) -> String {
        match (min, max) {
            (Some(lo), Some(hi)) => format!("{what} from {lo:?} to {hi:?}"),
            (Some(lo), None) => format!("{what}, at least {lo:?}"),
            (None, Some(hi)) => format!("{what}, at most {hi:?}"),
            (None, None) => what.to_string(),
        }
    }
    let kind = match p.ty.item() {
        Type::Int { min, max } => Some(bounded("integer", *min, *max)),
        Type::Float { min, max } => Some(bounded("number", *min, *max)),
        Type::Path { must } => Some(
            match must {
                PathKind::Any => "path",
                PathKind::Exists => "existing path",
                PathKind::File => "existing file",
                PathKind::Dir => "existing directory",
            }
            .to_string(),
        ),
        Type::Secret => Some("hidden".to_string()),
        Type::String | Type::Bool | Type::Enum { .. } | Type::Choices { .. } | Type::List { .. } => None,
    };
    let typed_list = p.ty.is_list() && !matches!(p.ty.item(), Type::Enum { .. } | Type::Choices { .. });
    match (kind, typed_list) {
        (Some(kind), true) => Some(format!("{kind}; one per line, empty line to finish")),
        (None, true) => Some("one per line, empty line to finish".to_string()),
        (kind, false) => kind,
    }
}

/// Ask for one parameter. `None` means the person cancelled.
fn ask(
    console: &mut dyn Console,
    recipe: &RecipeSchema,
    p: &ParamSchema,
    choices: &ChoiceResolver,
    ctx: &Context,
) -> Option<Value> {
    let item = p.ty.item();
    let unicode = ctx.unicode;

    // A closed set of values: pick from a list.
    let options: Option<Vec<String>> = match item {
        Type::Enum { values } => Some(values.clone()),
        // If the choices cannot be listed, fall back to typing one in; the
        // engine checks it.
        Type::Choices { .. } => choices(&recipe.path, &p.name).ok().filter(|values| !values.is_empty()),
        _ => None,
    };
    if let Some(options) = options {
        let mut select = Select::new(title(p), options.iter().map(Choice::new).collect());
        if p.ty.is_list() {
            select = select.multi();
        }
        let mut picked =
            run(console, &mut select, unicode)?.into_iter().filter_map(|i| options.get(i).cloned()).map(Value::Str);
        return if p.ty.is_list() { Some(Value::List(picked.collect())) } else { picked.next() };
    }

    if p.ty.is_list() {
        let bullet = View { width: 0, height: 0, unicode }.symbols().bullet;
        let mut values = Vec::new();
        let mut entered: Vec<Rich> = Vec::new();
        loop {
            let have_some = !values.is_empty();
            let validate = move |text: &str| match text {
                "" if have_some => Ok(()),
                "" => Err("enter at least one value".to_string()),
                text => item.parse(text).map(|_| ()),
            };
            let mut input = Input::new(title(p), Box::new(validate)).preface(entered.clone());
            if item.is_secret() {
                input = input.secret();
            }
            let text = run(console, &mut input, unicode)?;
            if text.is_empty() {
                return Some(Value::List(values));
            }
            let shown = if item.is_secret() { "(hidden)" } else { text.as_str() };
            entered.push(Rich::plain("  ").with(Role::Dim, bullet).with(Role::Plain, format!(" {shown}")));
            values.push(item.parse(&text).ok()?);
        }
    }

    if item.is_bool() {
        return run(console, &mut Confirm::new(title(p)), unicode).map(Value::Bool);
    }

    let validate = |text: &str| match text {
        "" => Err("a value is required".to_string()),
        text => p.ty.parse(text).map(|_| ()),
    };
    let mut input = Input::new(title(p), Box::new(validate));
    if item.is_secret() {
        input = input.secret();
    }
    let text = run(console, &mut input, unicode)?;
    p.ty.parse(&text).ok()
}

/// A word as it would be typed in a shell: quoted only when it has to be.
pub(crate) fn shell_word(text: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c);
    if !text.is_empty() && text.chars().all(safe) {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

/// The command line that `invocation` corresponds to, for showing after
/// prompts so that the non-interactive form can be learned (and pasted).
/// Secret values are replaced by `<SECRET>`.
pub fn equivalent_command(recipe: &RecipeSchema, invocation: &Invocation, flags: RunFlags, ctx: &Context) -> String {
    let mut words = vec![ctx.program.clone()];
    for (given, name) in
        [(flags.dry_run, "--dry-run"), (flags.trace, "--trace"), (flags.quiet, "--quiet"), (flags.yes, "--yes")]
    {
        if given {
            words.push(name.to_string());
        }
    }
    words.extend(recipe.path.iter().cloned());

    let word = |p: &ParamSchema, value: &Value| {
        if p.ty.is_secret() { "<SECRET>".to_string() } else { shell_word(&value.to_string()) }
    };
    let items = |value: &Value| -> Vec<Value> {
        match value {
            Value::List(items) => items.clone(),
            other => vec![other.clone()],
        }
    };
    let mut positionals: Vec<String> = Vec::new();
    let mut options: Vec<String> = Vec::new();
    for p in &recipe.params {
        let Some(value) = invocation.args.get(&p.name) else { continue };
        if p.is_positional() {
            positionals.extend(items(value).iter().map(|item| word(p, item)));
        } else if p.is_flag() {
            options.push(match (value, negation_id(recipe, p)) {
                (Value::Bool(false), Some(negation)) => format!("--{negation}"),
                (Value::Bool(false), None) => format!("--{}=false", p.name),
                _ => format!("--{}", p.name),
            });
        } else {
            for item in items(value) {
                let text = word(p, &item);
                // A value that looks like an option has to be attached.
                if text.starts_with('-') {
                    options.push(format!("--{}={text}", p.name));
                } else {
                    options.push(format!("--{}", p.name));
                    options.push(text);
                }
            }
        }
    }
    if positionals.iter().any(|w| w.starts_with('-')) {
        words.extend(options);
        words.push("--".to_string());
        words.extend(positionals);
    } else {
        words.extend(positionals);
        words.extend(options);
    }
    crate::text::sanitize(&words.join(" ")).into_owned()
}

// ---------------------------------------------------------------------------
// The recipe picker
// ---------------------------------------------------------------------------

/// Rows shown at once when the terminal is tall enough.
const PICKER_ROWS: usize = 15;

/// Every public recipe in public modules, depth first, with its path.
fn recipe_choices(schema: &Schema) -> Vec<(Vec<String>, Choice)> {
    fn walk(module: &ModuleSchema, out: &mut Vec<(Vec<String>, Choice)>) {
        for recipe in module.recipes.iter().filter(|r| !r.private) {
            let choice = Choice {
                label: recipe.path.join(" "),
                detail: recipe.positionals().map(help::positional_form).collect::<Vec<_>>().join(" "),
                description: recipe.summary().unwrap_or("").to_string(),
            };
            out.push((recipe.path.clone(), choice));
        }
        module.modules.iter().filter(|m| !m.private).for_each(|child| walk(child, out));
    }
    let mut out = Vec::new();
    walk(&schema.root, &mut out);
    out
}

fn choose_on(console: &mut dyn Console, schema: &Schema, ctx: &Context) -> Option<Vec<String>> {
    let (paths, choices): (Vec<_>, Vec<_>) = recipe_choices(schema).into_iter().unzip();
    let mut select = Select::new(Rich::of(Role::Bold, "Choose a recipe"), choices).with_filter_line(PICKER_ROWS);
    let picked = run(console, &mut select, ctx.unicode);
    // Leave no trace: what runs next says what was chosen.
    console.commit(&[]);
    picked.and_then(|indices| indices.first().and_then(|i| paths.get(*i).cloned()))
}

// ---------------------------------------------------------------------------
// Scripted runs
// ---------------------------------------------------------------------------

/// The prompts driven by canned input instead of a terminal, for tests and
/// for the preview example. Not part of the supported API.
#[doc(hidden)]
pub mod scripted {
    use super::*;

    /// What a scripted run showed.
    #[derive(Clone, Debug, Default)]
    pub struct Transcript {
        /// Each frame that was drawn, unstyled, lines joined with `\n`.
        pub frames: Vec<String>,
        /// The lines left on screen afterwards, styled for stderr.
        pub committed: Vec<String>,
    }

    /// Decode `input` as a terminal would deliver it: bytes, with escape
    /// sequences for the arrow keys and so on.
    fn console(input: &[u8], size: (usize, usize), ctx: &Context) -> ScriptConsole {
        let mut bytes = input.iter().copied();
        let mut keys: Vec<Key> = Vec::new();
        while let Some(first) = bytes.next() {
            keys.push(decode_key(first, &mut || bytes.next()));
        }
        ScriptConsole::new(keys, size, ctx.err)
    }

    fn transcript(console: ScriptConsole) -> Transcript {
        Transcript { frames: console.frames.iter().map(|lines| lines.join("\n")).collect(), committed: console.styled }
    }

    /// [`prompt_missing_with`](super::prompt_missing_with) on a terminal of
    /// `size` (columns, rows) where `input` is typed.
    #[allow(clippy::too_many_arguments)]
    pub fn prompt_missing(
        recipe: &RecipeSchema,
        invocation: Invocation,
        missing: &[String],
        flags: RunFlags,
        choices: &ChoiceResolver,
        ctx: &Context,
        size: (usize, usize),
        input: &[u8],
    ) -> (PromptOutcome, Transcript) {
        let mut console = console(input, size, ctx);
        let outcome = prompt_on(&mut console, recipe, invocation, missing, flags, choices, ctx);
        (outcome, transcript(console))
    }

    /// [`choose_recipe`](super::choose_recipe) on a terminal of `size`
    /// where `input` is typed.
    pub fn choose_recipe(
        schema: &Schema,
        ctx: &Context,
        size: (usize, usize),
        input: &[u8],
    ) -> (Option<Vec<String>>, Transcript) {
        let mut console = console(input, size, ctx);
        let picked = choose_on(&mut console, schema, ctx);
        (picked, transcript(console))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| vars.iter().find(|(k, _)| *k == name).map(|(_, v)| v.to_string())
    }

    #[test]
    fn interactive_needs_two_terminals_and_no_ci() {
        if !cfg!(unix) {
            return;
        }
        assert!(interactive(true, true, env(&[])));
        assert!(interactive(true, true, env(&[("TERM", "xterm-256color")])));
        assert!(!interactive(false, true, env(&[])), "stdin is piped");
        assert!(!interactive(true, false, env(&[])), "stderr is redirected");
        assert!(!interactive(true, true, env(&[("CI", "true")])));
        assert!(!interactive(true, true, env(&[("CI", "1")])));
        assert!(interactive(true, true, env(&[("CI", "")])));
        assert!(interactive(true, true, env(&[("CI", "false")])));
        assert!(!interactive(true, true, env(&[("TERM", "dumb")])));
    }

    #[test]
    fn shell_words_are_quoted_only_when_needed() {
        assert_eq!(shell_word("prod"), "prod");
        assert_eq!(shell_word("conf/prod.toml"), "conf/prod.toml");
        assert_eq!(shell_word("a=b,c:d@e%f+g"), "a=b,c:d@e%f+g");
        assert_eq!(shell_word(""), "''");
        assert_eq!(shell_word("two words"), "'two words'");
        assert_eq!(shell_word("it's"), "'it'\\''s'");
        assert_eq!(shell_word("$HOME"), "'$HOME'");
        assert_eq!(shell_word("日本"), "'日本'");
    }
}
