//! Help, overview and list rendering over a [`Schema`].
//!
//! Layout follows cargo and uv: plain headings, two aligned columns, dimmed
//! `[...]` annotations, no borders. Everything is wrapped to
//! [`Context::width`] with hanging indents.

use crate::globals::{self, GLOBALS, GlobalOpt};
use crate::style::{Context, Role, Styling};
use crate::text::{self, Layout, Rich, Row, Tok};
use jig_model::schema::{DefaultSchema, ModuleSchema, ParamSchema, RecipeSchema, Schema};
use jig_model::{PathKind, Type, Value};

const INDENT: usize = 2;
/// Widest recipe name plus positionals shown in a listing.
const MAX_SIGNATURE: usize = 30;
/// Longest default expression or choices source shown before it is cut.
const MAX_SOURCE: usize = 48;

// ---------------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------------

/// Help for jig itself: the root module's overview plus the global options.
/// With no schema (no jigfile, or it failed to load) only the generic part
/// is shown.
pub fn render_root_help(schema: Option<&Schema>, long: bool, ctx: &Context) -> String {
    let st = ctx.out;
    let mut out = String::new();
    let root = schema.map(|s| &s.root);

    match root.and_then(|r| r.doc.as_deref()).filter(|d| !d.trim().is_empty()) {
        Some(doc) => push_description(&mut out, doc, long, ctx),
        None if schema.is_none() => {
            out.push_str("A command runner with typed parameters\n\n");
        }
        None => {}
    }

    push_usage(&mut out, &root_usage(ctx, root), ctx.width, st);

    if let Some(root) = root {
        let sections = module_sections(root, &[]);
        if sections.is_empty() {
            out.push_str("\nThis jigfile has no recipes yet.\n");
        }
        push_sections(&mut out, &sections, ctx);
    }

    let (commands, options): (Vec<&GlobalOpt>, Vec<&GlobalOpt>) = GLOBALS.iter().partition(|g| g.command);
    let option_rows: Vec<Row> = options.iter().map(|g| global_row(g, long)).collect();
    let command_rows: Vec<Row> = commands.iter().map(|g| global_row(g, long)).collect();
    let layout = Layout::fit(option_rows.iter().chain(&command_rows), INDENT, ctx.width);
    out.push('\n');
    text::push_heading(&mut out, "Options", st);
    layout.push_rows(&mut out, &option_rows, st);
    out.push('\n');
    text::push_heading(&mut out, "Commands", st);
    layout.push_rows(&mut out, &command_rows, st);

    out.push('\n');
    match schema {
        Some(schema) => {
            if long {
                push_field(&mut out, "Jigfile", Rich::plain(ctx.display_path(&schema.jigfile)), ctx);
                out.push('\n');
            }
            push_footer(&mut out, &[], ctx);
        }
        None => {
            let mut toks = text::prose("No jigfile is loaded, so there are no recipes to show. Run", Role::Plain);
            toks.push(Tok::Unit(
                Rich::plain("`").with(Role::Literal, format!("{} --init", ctx.program)).with(Role::Plain, "`"),
            ));
            toks.extend(text::prose("to create one, or point at one with", Role::Plain));
            toks.push(Tok::Unit(
                Rich::plain("`")
                    .with(Role::Literal, "--file")
                    .with(Role::Plain, " ")
                    .with(Role::Placeholder, "<PATH>")
                    .with(Role::Plain, "`."),
            ));
            text::push_wrapped(&mut out, &toks, 0, ctx.width, st);
        }
    }
    out
}

/// Overview of a module: its recipes by group and its sub-modules.
pub fn render_module_help(module: &ModuleSchema, long: bool, ctx: &Context) -> String {
    let st = ctx.out;
    let mut out = String::new();
    if let Some(doc) = module.doc.as_deref().filter(|d| !d.trim().is_empty()) {
        push_description(&mut out, doc, long, ctx);
    }
    push_usage(&mut out, &module_usage(ctx, module), ctx.width, st);
    let sections = module_sections(module, &[]);
    if sections.is_empty() {
        out.push_str("\nThis module has no recipes.\n");
    }
    push_sections(&mut out, &sections, ctx);

    out.push('\n');
    text::push_heading(&mut out, "Options", st);
    let rows = [help_row(long)];
    Layout::fit(&rows, INDENT, ctx.width).push_rows(&mut out, &rows, st);

    out.push('\n');
    if long {
        push_field(&mut out, "Defined in", Rich::plain(ctx.display_path(&module.source)), ctx);
        out.push('\n');
    }
    push_footer(&mut out, &module.path, ctx);
    out
}

/// Help for one recipe. `long` adds the full description, examples,
/// dependencies, aliases and the source location.
pub fn render_recipe_help(recipe: &RecipeSchema, long: bool, ctx: &Context) -> String {
    let st = ctx.out;
    let mut out = String::new();
    if let Some(doc) = recipe.doc.as_deref().filter(|d| !d.trim().is_empty()) {
        push_description(&mut out, doc, long, ctx);
    }
    push_usage(&mut out, &[recipe_usage(ctx, recipe)], ctx.width, st);

    let arguments: Vec<Row> = recipe.positionals().map(|p| positional_row(p, long)).collect();
    let mut options: Vec<Row> = recipe.options().map(|p| option_row(p, long)).collect();
    options.push(help_row(long));
    let layout = Layout::fit(arguments.iter().chain(&options), INDENT, ctx.width);
    if !arguments.is_empty() {
        out.push('\n');
        text::push_heading(&mut out, "Arguments", st);
        layout.push_rows(&mut out, &arguments, st);
    }
    out.push('\n');
    text::push_heading(&mut out, "Options", st);
    layout.push_rows(&mut out, &options, st);

    if !long {
        return out;
    }

    if !recipe.examples.is_empty() {
        out.push('\n');
        text::push_heading(&mut out, "Examples", st);
        push_examples(&mut out, recipe, ctx);
    }
    if !recipe.dependencies.is_empty() {
        out.push('\n');
        text::push_heading(&mut out, "Dependencies", st);
        for dep in &recipe.dependencies {
            let (name, args) = dep.split_once(' ').map_or((dep.as_str(), ""), |(n, a)| (n, a));
            let mut line = Rich::of(Role::Literal, name);
            if !args.is_empty() {
                line.push(Role::Plain, format!(" {args}"));
            }
            text::push_wrapped(&mut out, &[Tok::Unit(line)], INDENT, ctx.width, st);
        }
    }

    out.push('\n');
    if !recipe.aliases.is_empty() {
        let mut names = Rich::new();
        for (i, alias) in recipe.aliases.iter().enumerate() {
            if i > 0 {
                names.push(Role::Plain, ", ");
            }
            names.push(Role::Literal, alias.as_str());
        }
        push_field(&mut out, if recipe.aliases.len() == 1 { "Alias" } else { "Aliases" }, names, ctx);
    }
    if recipe.confirm {
        let note = Rich::plain("asks before running; pass `")
            .with(Role::Literal, format!("{} --yes", ctx.program))
            .with(Role::Plain, "` to skip the question");
        push_field(&mut out, "Confirm", note, ctx);
    }
    let location = format!("{}:{}", ctx.display_path(&recipe.source.file), recipe.source.line);
    push_field(&mut out, "Defined in", Rich::plain(location), ctx);
    out
}

/// `--list`: every public recipe of `module` and of the modules below it,
/// by full command path.
pub fn render_list(module: &ModuleSchema, ctx: &Context) -> String {
    let st = ctx.out;
    let mut sections = Vec::new();
    list_sections(module, &module.path, true, &mut sections);
    if sections.is_empty() {
        return "No recipes.\n".to_string();
    }
    let layout = Layout::fit(sections.iter().flat_map(|s| &s.rows), INDENT, ctx.width);
    let mut out = String::new();
    for (i, section) in sections.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        push_section_heading(&mut out, section, ctx);
        layout.push_rows(&mut out, &section.rows, st);
    }
    out
}

// ---------------------------------------------------------------------------
// Sections of recipes and modules
// ---------------------------------------------------------------------------

struct Section {
    title: String,
    /// Plain text printed after the heading on the same line.
    subtitle: Option<String>,
    rows: Vec<Row>,
}

/// Group names in order of first use, recipes before modules.
fn group_order(module: &ModuleSchema) -> Vec<&str> {
    let mut groups: Vec<&str> = Vec::new();
    let recipes = module.recipes.iter().filter(|r| !r.private).filter_map(|r| r.group.as_deref());
    let modules = module.modules.iter().filter(|m| !m.private).filter_map(|m| m.group.as_deref());
    for group in recipes.chain(modules) {
        if !groups.contains(&group) {
            groups.push(group);
        }
    }
    groups
}

/// Sections for an overview: ungrouped recipes, then each group (its
/// recipes, then its modules), then ungrouped modules. `prefix` is put in
/// front of every recipe name.
fn module_sections(module: &ModuleSchema, prefix: &[String]) -> Vec<Section> {
    let recipes = || module.recipes.iter().filter(|r| !r.private);
    let modules = || module.modules.iter().filter(|m| !m.private);
    let is_default = |r: &RecipeSchema| module.default_recipe.as_deref() == Some(r.name.as_str());
    let mut sections = Vec::new();

    let rows: Vec<Row> =
        recipes().filter(|r| r.group.is_none()).map(|r| recipe_row(r, prefix, is_default(r))).collect();
    if !rows.is_empty() {
        sections.push(Section { title: "Recipes".to_string(), subtitle: None, rows });
    }
    for group in group_order(module) {
        let mut rows: Vec<Row> = recipes()
            .filter(|r| r.group.as_deref() == Some(group))
            .map(|r| recipe_row(r, prefix, is_default(r)))
            .collect();
        rows.extend(modules().filter(|m| m.group.as_deref() == Some(group)).map(module_row));
        sections.push(Section { title: text::capitalize(group), subtitle: None, rows });
    }
    let rows: Vec<Row> = modules().filter(|m| m.group.is_none()).map(module_row).collect();
    if !rows.is_empty() {
        sections.push(Section { title: "Modules".to_string(), subtitle: None, rows });
    }
    sections
}

/// Sections for `--list`: like an overview, but sub-modules are expanded
/// into sections of their own instead of being listed as rows.
fn list_sections(module: &ModuleSchema, prefix: &[String], top: bool, out: &mut Vec<Section>) {
    let recipes = || module.recipes.iter().filter(|r| !r.private);
    let is_default = |r: &RecipeSchema| module.default_recipe.as_deref() == Some(r.name.as_str());
    let groups = group_order(module);
    if top {
        let rows: Vec<Row> =
            recipes().filter(|r| r.group.is_none()).map(|r| recipe_row(r, prefix, is_default(r))).collect();
        if !rows.is_empty() {
            out.push(Section { title: "Recipes".to_string(), subtitle: None, rows });
        }
        for group in &groups {
            let rows: Vec<Row> = recipes()
                .filter(|r| r.group.as_deref() == Some(*group))
                .map(|r| recipe_row(r, prefix, is_default(r)))
                .collect();
            if !rows.is_empty() {
                out.push(Section { title: text::capitalize(group), subtitle: None, rows });
            }
        }
    } else {
        // Ungrouped first, then group by group, under the module's heading.
        let ungrouped = recipes().filter(|r| r.group.is_none());
        let grouped = groups.iter().flat_map(|g| recipes().filter(move |r| r.group.as_deref() == Some(*g)));
        let rows: Vec<Row> = ungrouped.chain(grouped).map(|r| recipe_row(r, prefix, is_default(r))).collect();
        if !rows.is_empty() {
            out.push(Section {
                title: format!("Module {}", module.path.join(" ")),
                subtitle: module.summary().map(str::to_string),
                rows,
            });
        }
    }
    for child in module.modules.iter().filter(|m| !m.private) {
        list_sections(child, &child.path, false, out);
    }
}

fn push_section_heading(out: &mut String, section: &Section, ctx: &Context) {
    let st = ctx.out;
    match &section.subtitle {
        Some(subtitle) => {
            let title = format!("{}:", section.title);
            let mut toks = vec![Tok::word(Role::Heading, title)];
            toks.extend(text::prose(subtitle, Role::Plain));
            let lines = text::wrap(&toks, ctx.width, ctx.width);
            for line in lines {
                line.render_into(out, st);
                out.push('\n');
            }
        }
        None => text::push_heading(out, &section.title, st),
    }
}

/// Print sections, each preceded by a blank line, with one shared
/// description column.
fn push_sections(out: &mut String, sections: &[Section], ctx: &Context) {
    let layout = Layout::fit(sections.iter().flat_map(|s| &s.rows), INDENT, ctx.width);
    for section in sections {
        out.push('\n');
        push_section_heading(out, section, ctx);
        layout.push_rows(out, &section.rows, ctx.out);
    }
}

fn recipe_row(recipe: &RecipeSchema, prefix: &[String], is_default: bool) -> Row {
    let mut name = prefix.join(" ");
    if !name.is_empty() {
        name.push(' ');
    }
    name.push_str(&recipe.name);
    // The positionals give the shape of the command at a glance; when
    // there are too many to keep the listing aligned, the rest become `...`.
    let mut left = Rich::of(Role::Literal, name);
    let forms: Vec<String> = recipe.positionals().map(positional_form).collect();
    for (i, form) in forms.iter().enumerate() {
        let more = if i + 1 < forms.len() { " ...".len() } else { 0 };
        if left.width() + 1 + text::width(form) + more > MAX_SIGNATURE {
            left.push(Role::Plain, " ");
            left.push(Role::Placeholder, "...");
            break;
        }
        left.push(Role::Plain, " ");
        left.push(Role::Placeholder, form.as_str());
    }
    let mut right = recipe.summary().map(|s| text::prose(s, Role::Plain)).unwrap_or_default();
    if is_default {
        right.push(note("[default]"));
    }
    match recipe.aliases.as_slice() {
        [] => {}
        [one] => right.push(note(format!("[alias: {one}]"))),
        many => right.push(note(format!("[aliases: {}]", many.join(", ")))),
    }
    Row { left, right }
}

fn module_row(module: &ModuleSchema) -> Row {
    let mut right = module.summary().map(|s| text::prose(s, Role::Plain)).unwrap_or_default();
    let count = recipe_count(module);
    right.push(note(if count == 1 { "[1 recipe]".to_string() } else { format!("[{count} recipes]") }));
    Row { left: Rich::of(Role::Literal, module.name.as_str()), right }
}

/// Public recipes in a module and the public modules below it.
fn recipe_count(module: &ModuleSchema) -> usize {
    module.recipes.iter().filter(|r| !r.private).count()
        + module.modules.iter().filter(|m| !m.private).map(recipe_count).sum::<usize>()
}

fn note(text: impl Into<String>) -> Tok {
    Tok::word(Role::Dim, text)
}

// ---------------------------------------------------------------------------
// Pieces shared by the screens
// ---------------------------------------------------------------------------

/// The summary line, then with `long` the rest of the doc comment.
fn push_description(out: &mut String, doc: &str, long: bool, ctx: &Context) {
    let doc = doc.trim_matches('\n');
    let (summary, body) = doc.split_once('\n').unwrap_or((doc, ""));
    text::push_wrapped(out, &text::prose(summary, Role::Plain), 0, ctx.width, ctx.out);
    out.push('\n');
    if long && !body.trim().is_empty() {
        text::push_wrapped(out, &text::prose(body, Role::Plain), 0, ctx.width, ctx.out);
        out.push('\n');
    }
}

/// `Label: value`, wrapped under the value.
fn push_field(out: &mut String, label: &str, value: Rich, ctx: &Context) {
    let lead = label.len() + 2;
    let avail = ctx.width.saturating_sub(lead).max(16);
    for (i, line) in text::wrap(&text::words(&value), avail, avail).iter().enumerate() {
        if i == 0 {
            ctx.out.paint_into(out, Role::Heading, &format!("{label}:"));
            out.push(' ');
        } else {
            text::pad(out, lead);
        }
        line.render_into(out, ctx.out);
        out.push('\n');
    }
}

fn push_footer(out: &mut String, module: &[String], ctx: &Context) {
    let mut command = ctx.program.clone();
    for seg in module {
        command.push(' ');
        command.push_str(seg);
    }
    let mut toks = vec![Tok::word(Role::Plain, "See")];
    toks.push(Tok::Unit(
        Rich::plain("`")
            .with(Role::Literal, command)
            .with(Role::Plain, " ")
            .with(Role::Placeholder, "<RECIPE>")
            .with(Role::Plain, " ")
            .with(Role::Literal, "--help")
            .with(Role::Plain, "`"),
    ));
    toks.extend(text::prose("for a recipe's arguments and options.", Role::Plain));
    text::push_wrapped(out, &toks, 0, ctx.width, ctx.out);
}

fn push_examples(out: &mut String, recipe: &RecipeSchema, ctx: &Context) {
    let st = ctx.out;
    const PROMPT: &str = "$ ";
    let widest = recipe.examples.iter().map(|e| text::width(&e.command)).max().unwrap_or(0);
    let described = recipe.examples.iter().any(|e| e.description.is_some());
    // Descriptions sit beside the commands as trailing comments when every
    // one fits; otherwise each goes on a line above its command.
    let comment_at = INDENT + PROMPT.len() + widest + 2;
    let beside = recipe
        .examples
        .iter()
        .all(|e| e.description.as_deref().is_none_or(|d| comment_at + 2 + text::width(d) <= ctx.width));
    for (i, example) in recipe.examples.iter().enumerate() {
        if beside {
            text::pad(out, INDENT);
            st.paint_into(out, Role::Dim, PROMPT);
            st.paint_into(out, Role::Literal, &example.command);
            if let Some(description) = &example.description {
                text::pad(out, widest - text::width(&example.command) + 2);
                st.paint_into(out, Role::Dim, &format!("# {description}"));
            }
            out.push('\n');
            continue;
        }
        if i > 0 && described {
            out.push('\n');
        }
        if let Some(description) = &example.description {
            let avail = ctx.width.saturating_sub(INDENT + 2).max(16);
            for line in text::wrap(&text::prose(description, Role::Dim), avail, avail) {
                text::pad(out, INDENT);
                st.paint_into(out, Role::Dim, "# ");
                line.render_into(out, st);
                out.push('\n');
            }
        }
        // A command too long for the line continues with a backslash, as
        // it would be typed.
        let words: Vec<Tok> = shell_words(&example.command).into_iter().map(|w| Tok::word(Role::Literal, w)).collect();
        let first = ctx.width.saturating_sub(INDENT + PROMPT.len() + 2).max(16);
        let lines = text::wrap(&words, first, first.saturating_sub(4).max(12));
        for (j, line) in lines.iter().enumerate() {
            text::pad(out, INDENT);
            if j == 0 {
                st.paint_into(out, Role::Dim, PROMPT);
            } else {
                text::pad(out, PROMPT.len() + 4);
            }
            line.render_into(out, st);
            if j + 1 < lines.len() {
                st.paint_into(out, Role::Dim, " \\");
            }
            out.push('\n');
        }
    }
}

/// Split a command at spaces that are not inside quotes.
fn shell_words(command: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut quote: Option<char> = None;
    let mut start = None;
    for (i, c) in command.char_indices() {
        match (quote, c) {
            (None, ' ') => {
                if let Some(s) = start.take() {
                    words.push(&command[s..i]);
                }
                continue;
            }
            (None, '\'' | '"') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            _ => {}
        }
        start.get_or_insert(i);
    }
    if let Some(s) = start {
        words.push(&command[s..]);
    }
    words
}

// ---------------------------------------------------------------------------
// Usage lines
// ---------------------------------------------------------------------------

fn placeholder(text: &str) -> Tok {
    Tok::word(Role::Placeholder, text)
}

fn command_tok(ctx: &Context, path: &[String]) -> Tok {
    let mut command = ctx.program.clone();
    for seg in path {
        command.push(' ');
        command.push_str(seg);
    }
    Tok::word(Role::Literal, command)
}

/// Usage variants for jig itself.
pub(crate) fn root_usage(ctx: &Context, root: Option<&ModuleSchema>) -> Vec<Vec<Tok>> {
    let recipe = if root.is_some_and(|r| r.default_recipe.is_some()) { "[RECIPE]" } else { "<RECIPE>" };
    let mut variants =
        vec![vec![command_tok(ctx, &[]), placeholder("[OPTIONS]"), placeholder(recipe), placeholder("[ARGS]...")]];
    if root.is_none_or(|r| r.modules.iter().any(|m| !m.private)) {
        variants.push(vec![
            command_tok(ctx, &[]),
            placeholder("[OPTIONS]"),
            placeholder("<MODULE>"),
            placeholder("[RECIPE]"),
            placeholder("[ARGS]..."),
        ]);
    }
    variants
}

/// Usage variants for a module.
pub(crate) fn module_usage(ctx: &Context, module: &ModuleSchema) -> Vec<Vec<Tok>> {
    if module.path.is_empty() {
        return root_usage(ctx, Some(module));
    }
    let recipe = if module.default_recipe.is_some() { "[RECIPE]" } else { "<RECIPE>" };
    let mut variants = vec![vec![command_tok(ctx, &module.path), placeholder(recipe), placeholder("[ARGS]...")]];
    if module.modules.iter().any(|m| !m.private) {
        variants.push(vec![
            command_tok(ctx, &module.path),
            placeholder("<MODULE>"),
            placeholder("[RECIPE]"),
            placeholder("[ARGS]..."),
        ]);
    }
    variants
}

/// `jig deploy [OPTIONS] --token <SECRET> <ENV>`: required options are
/// spelled out, the rest are `[OPTIONS]`.
pub(crate) fn recipe_usage(ctx: &Context, recipe: &RecipeSchema) -> Vec<Tok> {
    let mut toks = vec![command_tok(ctx, &recipe.path)];
    if recipe.options().any(|p| !p.required) {
        toks.push(placeholder("[OPTIONS]"));
    }
    toks.extend(recipe.options().filter(|p| p.required).map(|p| Tok::Unit(option_form(p))));
    toks.extend(recipe.positionals().map(|p| placeholder(&positional_form(p))));
    toks
}

/// Print `Usage: ...`, one variant per line, wrapped with a hanging indent.
pub(crate) fn push_usage(out: &mut String, variants: &[Vec<Tok>], width: usize, st: Styling) {
    const LABEL: &str = "Usage:";
    let lead = LABEL.len() + 1;
    for (i, variant) in variants.iter().enumerate() {
        let first = width.saturating_sub(lead).max(16);
        let lines = text::wrap(variant, first, first.saturating_sub(4).max(16));
        for (j, line) in lines.iter().enumerate() {
            if i == 0 && j == 0 {
                st.paint_into(out, Role::Heading, LABEL);
                out.push(' ');
            } else {
                text::pad(out, if j == 0 { lead } else { lead + 4 });
            }
            line.render_into(out, st);
            out.push('\n');
        }
    }
}

// ---------------------------------------------------------------------------
// Parameters
// ---------------------------------------------------------------------------

fn placeholder_name(name: &str) -> String {
    name.to_uppercase().replace('-', "_")
}

/// The `<VALUE_NAME>` of an option: the type, or the option's own name for
/// enumerations, where the type name would say nothing.
pub(crate) fn value_name(p: &ParamSchema) -> String {
    match p.ty.item() {
        Type::Enum { .. } | Type::Choices { .. } => placeholder_name(&p.name),
        _ => p.ty.value_name().to_string(),
    }
}

/// `<ENV>`, `[FILTER]`, `<FILES>...` or `[FILES]...`.
pub(crate) fn positional_form(p: &ParamSchema) -> String {
    let name = placeholder_name(&p.name);
    let dots = if p.ty.is_list() { "..." } else { "" };
    if p.required { format!("<{name}>{dots}") } else { format!("[{name}]{dots}") }
}

/// `--replicas <INT>` or `--dry-run`.
pub(crate) fn option_form(p: &ParamSchema) -> Rich {
    let mut form = Rich::of(Role::Literal, format!("--{}", p.name));
    if !p.is_flag() {
        form.push(Role::Plain, " ");
        form.push(Role::Placeholder, format!("<{}>", value_name(p)));
    }
    form
}

/// How a parameter is referred to in messages.
pub(crate) fn param_form(p: &ParamSchema) -> Rich {
    if p.is_positional() { Rich::of(Role::Placeholder, positional_form(p)) } else { option_form(p) }
}

fn positional_row(p: &ParamSchema, long: bool) -> Row {
    Row { left: Rich::of(Role::Placeholder, positional_form(p)), right: param_description(p, long) }
}

fn option_row(p: &ParamSchema, long: bool) -> Row {
    let mut left = Rich::new();
    match p.short() {
        Some(short) => {
            left.push(Role::Literal, format!("-{short}"));
            left.push(Role::Plain, ", ");
        }
        None => left.push(Role::Plain, "    "),
    }
    left.push(Role::Literal, format!("--{}", p.name));
    if p.negatable {
        left.push(Role::Plain, ", ");
        left.push(Role::Literal, format!("--no-{}", p.name));
    }
    if !p.is_flag() {
        left.push(Role::Plain, " ");
        left.push(Role::Placeholder, format!("<{}>", value_name(p)));
    }
    Row { left, right: param_description(p, long) }
}

fn help_row(long: bool) -> Row {
    let text = if long { "Print help (see a summary with `-h`)" } else { "Print help (see more with `--help`)" };
    Row {
        left: Rich::of(Role::Literal, "-h").with(Role::Plain, ", ").with(Role::Literal, "--help"),
        right: text::prose(text, Role::Plain),
    }
}

fn global_row(g: &GlobalOpt, long: bool) -> Row {
    let mut left = Rich::new();
    match g.short {
        Some(short) => {
            left.push(Role::Literal, format!("-{short}"));
            left.push(Role::Plain, ", ");
        }
        None => left.push(Role::Plain, "    "),
    }
    left.push(Role::Literal, format!("--{}", g.long));
    if let Some(value) = g.value {
        left.push(Role::Plain, " ");
        left.push(Role::Placeholder, format!("<{value}>"));
    }
    let help = match (g.long, long) {
        (globals::HELP, true) => "Print help (see a summary with `-h`)",
        _ => g.help,
    };
    let mut right = text::prose(help, Role::Plain);
    if long && !g.more.is_empty() {
        if let Some(Tok::Unit(last)) = right.last_mut() {
            last.push(Role::Plain, ".");
        }
        right.extend(text::prose(g.more, Role::Plain));
    }
    right.extend(g.notes.iter().map(|n| note(*n)));
    Row { left, right }
}

/// A parameter's doc (first line, or all of it with `long`) followed by its
/// annotations.
fn param_description(p: &ParamSchema, long: bool) -> Vec<Tok> {
    let doc = p.doc.as_deref().unwrap_or("").trim_matches('\n');
    let doc = if long { doc } else { doc.lines().next().unwrap_or("") };
    let mut toks = text::prose(doc, Role::Plain);
    toks.extend(annotations(p).into_iter().map(note));
    toks
}

/// The dimmed `[...]` notes after a parameter's description.
pub(crate) fn annotations(p: &ParamSchema) -> Vec<String> {
    let mut notes = Vec::new();
    let item = p.ty.item();

    if let Some(default) = &p.default {
        notes.extend(default_note(p, default));
    }

    match item {
        Type::Enum { values } => notes.push(format!("[possible values: {}]", values.join(", "))),
        Type::Choices { source } => notes.push(format!("[values from: {}]", text::truncate(source, MAX_SOURCE))),
        Type::Bool if p.is_positional() => notes.push("[possible values: true, false]".to_string()),
        Type::Int { min, max } => {
            notes.extend(range_note(*min, *max).or(p.is_positional().then(|| "[integer]".to_string())))
        }
        Type::Float { min, max } => {
            // `{:?}` keeps the decimal point: `0.0..1.0`, not `0..1`.
            let bounds = range_note(min.map(|x| format!("{x:?}")), max.map(|x| format!("{x:?}")));
            notes.extend(bounds.or(p.is_positional().then(|| "[number]".to_string())))
        }
        Type::Path { must } => {
            match must {
                PathKind::Any => {}
                PathKind::Exists => notes.push("[must exist]".to_string()),
                PathKind::File => notes.push("[existing file]".to_string()),
                PathKind::Dir => notes.push("[existing directory]".to_string()),
            };
        }
        Type::Secret if p.is_positional() => notes.push("[secret]".to_string()),
        _ => {}
    }

    if p.ty.is_list() && !p.is_positional() {
        notes.push("[repeatable]".to_string());
    }
    if p.required && !p.is_positional() {
        notes.push("[required]".to_string());
    }
    notes
}

fn range_note<T: std::fmt::Display>(min: Option<T>, max: Option<T>) -> Option<String> {
    match (min, max) {
        (Some(lo), Some(hi)) => Some(format!("[range: {lo}..{hi}]")),
        (Some(lo), None) => Some(format!("[min: {lo}]")),
        (None, Some(hi)) => Some(format!("[max: {hi}]")),
        (None, None) => None,
    }
}

fn default_note(p: &ParamSchema, default: &DefaultSchema) -> Option<String> {
    if let Some(env) = &default.env {
        return Some(format!("[env: {env}]"));
    }
    if p.ty.is_secret() {
        // Never echo a secret, not even its default.
        return None;
    }
    match &default.value {
        Some(Value::Bool(false)) => None,
        Some(Value::Str(s)) if s.is_empty() => None,
        Some(Value::List(items)) if items.is_empty() => None,
        Some(Value::List(items)) => {
            Some(format!("[default: {}]", items.iter().map(Value::to_string).collect::<Vec<_>>().join(", ")))
        }
        Some(value) => Some(format!("[default: {value}]")),
        // Not a constant. A lone command reads as one in its backticks;
        // anything else is marked as an expression, so that a variable `v`
        // is not taken for the text "v".
        None => {
            let source = default.source.trim();
            let command = source.len() > 2
                && source.starts_with('`')
                && source.ends_with('`')
                && source.matches('`').count() == 2;
            let shown = text::truncate(source, MAX_SOURCE);
            Some(if command { format!("[default: {shown}]") } else { format!("[default: value of {shown}]") })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_words_keep_quoted_text_together() {
        assert_eq!(shell_words("jig deploy prod --replicas 4"), ["jig", "deploy", "prod", "--replicas", "4"]);
        assert_eq!(shell_words("jig greet \"big world\"  --shout"), ["jig", "greet", "\"big world\"", "--shout"]);
        assert_eq!(shell_words("echo 'a \"b c' d"), ["echo", "'a \"b c'", "d"]);
        assert_eq!(shell_words(" x "), ["x"]);
        assert!(shell_words("").is_empty());
    }

    #[test]
    fn ranges() {
        assert_eq!(range_note(Some(1), Some(16)).as_deref(), Some("[range: 1..16]"));
        assert_eq!(range_note(Some(1), None).as_deref(), Some("[min: 1]"));
        assert_eq!(range_note(None, Some(16)).as_deref(), Some("[max: 16]"));
        assert_eq!(range_note::<i64>(None, None), None);
    }
}
