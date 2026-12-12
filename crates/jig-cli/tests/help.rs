//! Snapshot tests of everything jig prints about a schema: help at every
//! level, the list, and usage errors, at 80 columns and at a narrow 50.
//!
//! The expected output lives in `tests/snapshots/`. Regenerate with
//! `UPDATE_SNAPSHOTS=1 cargo test -p jig-cli --test help` and review the
//! diff by eye: these files are the reference for how jig looks.

mod common;

use common::*;
use jig_cli::Context;
use jig_model::schema::Schema;
use jig_model::{PathKind, Type, Value};

const WIDTHS: [usize; 2] = [80, 50];

/// What `line` prints against `schema`: help text or a rendered error.
fn output(schema: Option<&Schema>, line: &str, ctx: &Context) -> String {
    match parse_with(schema, line, ctx) {
        Ok(jig_cli::Action::Print(text)) => text,
        Ok(action) => panic!("`{line}` printed nothing: {action:?}"),
        Err(err) => err.rendered().to_string(),
    }
}

/// Several commands in one snapshot, each under a `$ command` line.
fn transcript(schema: Option<&Schema>, lines: &[&str], ctx: &Context) -> String {
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&format!("$ {line}\n"));
        out.push_str(&output(schema, line, ctx));
    }
    out
}

/// One recipe with every kind of parameter and annotation.
fn kitchen_sink() -> Schema {
    let convert = recipe(
        "convert",
        12,
        vec![
            pos("input", path(PathKind::File)).doc("File to read"),
            pos("count", int(None, None)).default("1", 1).doc("How many times to run"),
            pos("scale", float(Some(0.0), Some(1.0))).default_expr("default_scale").doc("Scale factor"),
            pos("strict", Type::Bool).default("true", true),
            pos("extra", list(Type::String)).default("[]", Value::List(vec![])).doc("Passed through untouched"),
            opt("out", Some('o'), path(PathKind::Dir)).doc("Where to write"),
            opt("format", None, one_of(&["json", "yaml", "toml"]))
                .default("\"json\"", "json")
                .doc("Output format\n\nEvery format carries the same data.\nPick `toml` for people and `json` for programs."),
            opt("level", Some('l'), int(Some(0), None)).default("3", 3).doc("Compression level"),
            opt("limit", None, int(None, Some(10))).default("10", 10),
            opt("ratio", None, float(None, None)).default("1.5", 1.5),
            opt("branch", None, Type::String).default_expr("`git branch --show-current`").doc("Branch to read from"),
            opt("user", Some('u'), Type::String).default_env("env(\"USER\")", "USER").doc("Who is converting"),
            opt("key", None, Type::Secret).doc("Signing key"),
            opt("include", Some('I'), list(path(PathKind::Exists)))
                .default("[\"src\", \"lib\"]", Value::List(vec!["src".into(), "lib".into()]))
                .doc("Directories to search"),
            opt("verbose", Some('v'), Type::Bool).doc("Say more"),
            opt("cache", None, Type::Bool).default("true", true).doc("Use the build cache"),
            opt("a-rather-long-option-name", None, Type::String).default("\"x\"", "x").doc("Wider than the column allows"),
        ],
    )
    .doc("Convert a file between formats\n\nReads the input, converts it and writes the result.\n\n- lossless where the formats allow\n- streaming, so large files are fine\n\n    jig convert in.json --out dist")
    .alias("conv")
    .alias("cv")
    .example("jig convert data.json --out dist --format yaml", Some("Convert one file"))
    .example("jig convert data.json 3 0.5 --out dist --key \"$KEY\" -I src -I vendor --verbose", Some("Everything at once, with a description long enough that it cannot sit beside the command"));
    let bare = recipe("bare", 40, vec![]);
    let mut root = module(
        "",
        "jigfile",
        Some("Tools for the converter\n\nEverything here is safe to run twice."),
        vec![convert, bare],
        vec![],
    );
    root.default_recipe = None;
    schema(root)
}

/// Docs in scripts that are wide or written without spaces.
fn international() -> Schema {
    let greet = recipe(
        "greet",
        3,
        vec![
            pos("name", Type::String).default("\"世界\"", "世界").doc("挨拶する相手の名前"),
            opt("lang", Some('l'), one_of(&["日本語", "español", "عربى"])).default("\"日本語\"", "日本語").doc("Язык приветствия"),
            flag("loud").doc("大きな声で挨拶します。とても長い説明文なので必ず折り返されます"),
        ],
    )
    .doc("挨拶を表示する — affiche une salutation\n\nNaïve café résumé: ünïcödé everywhere, and the widths still line up.")
    .group("日本語");
    let build = recipe("build", 9, vec![]).doc("Собрать проект");
    schema(module("", "jigfile", None, vec![greet, build], vec![]))
}

// --- the demo --------------------------------------------------------------

#[test]
fn root_help() {
    let schema = demo();
    for width in WIDTHS {
        let ctx = ctx(width);
        snapshot(&format!("root_short_{width}"), &output(Some(&schema), "jig -h", &ctx));
        snapshot(&format!("root_long_{width}"), &output(Some(&schema), "jig --help", &ctx));
    }
}

#[test]
fn bare_jig_overview_is_the_short_root_help() {
    let schema = demo_without_default();
    let ctx = ctx(80);
    assert_eq!(output(Some(&schema), "jig", &ctx), output(Some(&schema), "jig -h", &ctx));
}

#[test]
fn root_help_without_a_jigfile() {
    for width in WIDTHS {
        snapshot(&format!("root_no_jigfile_{width}"), &output(None, "jig -h", &ctx(width)));
    }
}

#[test]
fn module_help() {
    let schema = demo();
    for width in WIDTHS {
        let ctx = ctx(width);
        snapshot(
            &format!("module_{width}"),
            &transcript(Some(&schema), &["jig db -h", "jig db --help", "jig docker -h"], &ctx),
        );
    }
}

#[test]
fn recipe_help() {
    let schema = demo();
    for width in WIDTHS {
        let ctx = ctx(width);
        snapshot(&format!("recipe_deploy_short_{width}"), &output(Some(&schema), "jig deploy -h", &ctx));
        snapshot(&format!("recipe_deploy_long_{width}"), &output(Some(&schema), "jig deploy --help", &ctx));
        snapshot(&format!("recipe_test_long_{width}"), &output(Some(&schema), "jig test --help", &ctx));
        snapshot(
            &format!("recipe_others_{width}"),
            &transcript(
                Some(&schema),
                &["jig db migrate -h", "jig db seed --help", "jig build --help", "jig clean --help", "jig fmt -h"],
                &ctx,
            ),
        );
    }
}

#[test]
fn recipe_help_at_sixty_columns() {
    // Narrow enough that annotations no longer fit beside the text: each
    // moves to a line of its own rather than breaking in the middle.
    let schema = demo();
    let ctx = ctx(60);
    let text = transcript(Some(&schema), &["jig deploy --help", "jig test --help", "jig build -n"], &ctx);
    snapshot("recipe_60", &text);
    assert_tidy(&text, 60);
}

#[test]
fn list_of_recipes() {
    let schema = demo();
    for width in WIDTHS {
        let ctx = ctx(width);
        snapshot(&format!("list_{width}"), &transcript(Some(&schema), &["jig --list", "jig --list db"], &ctx));
    }
}

#[test]
fn usage_errors() {
    let schema = demo();
    let lines = [
        "jig biuld",
        "jig migrate",
        "jig db migrat",
        "jig frobnicate",
        "jig deploy",
        "jig deploy stagin",
        "jig deploy prod --replcas 3",
        "jig deploy prod --replicas 40",
        "jig deploy prod --replicas",
        "jig db migrate --env",
        "jig build --dry-run",
        "jig build -n",
        "jig build --file other.jig",
        "jig --replicas 4 deploy prod",
        "jig db::migrat",
        "jig build --release false",
        "jig build extra",
        "jig greet -5",
        "jig --relase build",
        "jig --colour always",
        "jig --color sometimes build",
        "jig db --dry-run migrate",
        "jig --list --dump",
        "jig --port 8080",
    ];
    for width in WIDTHS {
        snapshot(&format!("errors_{width}"), &transcript(Some(&schema), &lines, &ctx(width)));
    }
    snapshot("errors_no_jigfile_80", &transcript(None, &["jig build", "jig --bogus"], &ctx(80)));
}

// --- every annotation ------------------------------------------------------

#[test]
fn kitchen_sink_help() {
    let schema = kitchen_sink();
    for width in WIDTHS {
        let ctx = ctx(width);
        snapshot(&format!("sink_short_{width}"), &output(Some(&schema), "jig convert -h", &ctx));
        snapshot(&format!("sink_long_{width}"), &output(Some(&schema), "jig convert --help", &ctx));
        snapshot(
            &format!("sink_root_{width}"),
            &transcript(Some(&schema), &["jig", "jig --help", "jig convert", "jig bare -h"], &ctx),
        );
    }
}

#[test]
fn defaults_show_values_and_mark_expressions() {
    let recipe = recipe(
        "t",
        1,
        vec![
            opt("literal", None, Type::String).default("\"v\"", "v"),
            // A constant variable: the engine sends its value.
            opt("constant", None, Type::String).default("v", "hello"),
            // A variable that is only known at run time.
            opt("variable", None, Type::String).default_expr("v"),
            opt("call", None, int(Some(1), None)).default_expr("num_cpus()"),
            opt("joined", None, Type::String).default_expr("prefix + \"-\" + `git rev-parse --short HEAD`"),
            opt("command", None, Type::String).default_expr("`git branch --show-current`"),
            opt("from-env", None, Type::String).default_env("env(\"HOME\")", "HOME"),
            opt("empty", None, Type::String).default("\"\"", ""),
            opt("off", None, Type::Bool).default("false", false),
        ],
    );
    let schema = schema(module("", "jigfile", None, vec![recipe], vec![]));
    assert_eq!(
        output(Some(&schema), "jig t -h", &ctx(80)),
        "\
Usage: jig t [OPTIONS]

Options:
      --literal <STRING>   [default: v]
      --constant <STRING>  [default: hello]
      --variable <STRING>  [default: value of v]
      --call <INT>         [default: value of num_cpus()] [min: 1]
      --joined <STRING>    [default: value of prefix + \"-\" +
                           `git rev-parse --short HEAD`]
      --command <STRING>   [default: `git branch --show-current`]
      --from-env <STRING>  [env: HOME]
      --empty <STRING>
      --off
  -h, --help               Print help (see more with `--help`)
"
    );
}

#[test]
fn paths_above_the_working_directory_are_relative() {
    let schema = demo();
    let below = |dir: &str| Context { cwd: Some(std::path::PathBuf::from(DEMO_DIR).join(dir)), ..Context::plain(80) };
    let field = |text: &str, label: &str| text.lines().find(|l| l.starts_with(label)).unwrap_or_default().to_string();
    // From a subdirectory of the project.
    let ctx = below("src/app");
    assert_eq!(field(&output(Some(&schema), "jig --help", &ctx), "Jigfile:"), "Jigfile: ../../jigfile");
    assert_eq!(field(&output(Some(&schema), "jig deploy --help", &ctx), "Defined in:"), "Defined in: ../../jigfile:41");
    assert_eq!(field(&output(Some(&schema), "jig db --help", &ctx), "Defined in:"), "Defined in: ../../db.jig");
    assert_eq!(
        field(&output(Some(&schema), "jig db migrate --help", &ctx), "Defined in:"),
        "Defined in: ../../db.jig:7"
    );
    // From far below, or from somewhere else entirely, absolute.
    let ctx = below("a/b/c/d");
    assert_eq!(field(&output(Some(&schema), "jig --help", &ctx), "Jigfile:"), "Jigfile: /work/demo/jigfile");
    let ctx = Context { cwd: Some("/home/someone".into()), ..Context::plain(80) };
    assert_eq!(
        field(&output(Some(&schema), "jig deploy --help", &ctx), "Defined in:"),
        "Defined in: /work/demo/jigfile:41"
    );
}

#[test]
fn secrets_are_never_shown() {
    let hidden =
        recipe("login", 1, vec![opt("token", None, Type::Secret).default("\"hunter2\"", "hunter2").doc("API token")]);
    let schema = schema(module("", "jigfile", None, vec![hidden], vec![]));
    let help = output(Some(&schema), "jig login --help", &ctx(80));
    assert!(help.contains("--token <SECRET>  API token\n"), "{help}");
    assert!(!help.contains("hunter2"));
}

// --- wide and non-ASCII text -----------------------------------------------

#[test]
fn international_help() {
    let schema = international();
    for width in [80, 40] {
        let ctx = ctx(width);
        let text = transcript(Some(&schema), &["jig -h", "jig greet --help"], &ctx);
        snapshot(&format!("international_{width}"), &text);
        assert_tidy(&text, width);
    }
}

// --- text that tries to drive the terminal ---------------------------------

/// Set the window title; clear the screen; a C1 CSI; a bell and a
/// carriage return.
const NASTY: [&str; 4] = ["\x1b]0;owned\x07", "\x1b[2J\x1b[H", "\u{9b}31m", "\x07\rgone"];

/// A schema with escape sequences in every string a jigfile, a `choices`
/// command or a file name can supply.
fn nasty() -> Schema {
    let [title, clear, c1, bell] = NASTY;
    let ship = recipe(
        &format!("ship{clear}"),
        3,
        vec![
            pos("env", one_of(&[&format!("dev{title}"), &format!("prod{c1}")]))
                .doc(&format!("Where{clear} to\n\nMore{bell} about it")),
            opt("tag", Some('t'), Type::String)
                .default_expr(&format!("`git describe{title}`"))
                .doc(&format!("Tag{c1}")),
            opt("mode", None, Type::Choices { source: format!("`modes{clear}`") })
                .default(&format!("\"a{bell}\""), format!("a{bell}").as_str()),
        ],
    )
    .doc(&format!("Ship{title} it\n\nLong{clear} description\twith a tab{c1}."))
    .group(&format!("ops{clear}"))
    .alias(&format!("s{bell}"))
    .example(&format!("jig ship{clear} prod"), Some(&format!("Really{title}")))
    .deps(&[&format!("build{c1} --fast")]);
    let mut tools = module(
        &format!("tools{title}"),
        &format!("tools{clear}.jig"),
        Some(&format!("Tools{bell}")),
        vec![recipe("x", 1, vec![]).doc(&format!("X{c1}"))],
        vec![],
    );
    tools.group = Some(format!("ops{clear}"));
    let mut root = module(
        "",
        &format!("jig{title}file"),
        Some(&format!("Project{clear}\n\nAbout{title}")),
        vec![ship],
        vec![tools],
    );
    root.recipes[0].source.file = std::path::PathBuf::from(DEMO_DIR).join(format!("jig{title}file"));
    schema(root)
}

/// Everything that can be printed about `nasty`, with the words on the
/// command line being nasty too.
fn nasty_screens(ctx: &Context) -> Vec<String> {
    use jig_cli::{RunFlags, scripted};
    let [title, clear, c1, bell] = NASTY;
    let schema = nasty();
    let ship = format!("ship{clear}");
    let run = |words: &[&str]| -> String {
        let argv: Vec<std::ffi::OsString> =
            std::iter::once("jig").chain(words.iter().copied()).map(Into::into).collect();
        match jig_cli::parse(&argv, Some(&schema), ctx) {
            Ok(jig_cli::Action::Print(text)) => text,
            Ok(action) => format!("{action:?}").replace(|c: char| c.is_control(), ""),
            Err(err) => format!("{}{}", err.rendered(), err.message()),
        }
    };
    let choices = move |_: &[String], _: &str| Ok(vec![format!("fast{title}"), format!("slow{clear}")]);
    let recipe = schema.recipe(&[ship.as_str()]).unwrap();
    let all: Vec<String> = recipe.params.iter().map(|p| p.name.clone()).collect();
    let (_, prompts) = scripted::prompt_missing(
        recipe,
        jig_model::Invocation::new([ship.as_str()]),
        &all,
        RunFlags::default(),
        &choices,
        ctx,
        (80, 24),
        b"\rv1\r\r",
    );
    let (_, picker) = scripted::choose_recipe(&schema, ctx, (80, 24), b"sh\r");
    let mut screens = vec![
        run(&["-h"]),
        run(&["--help"]),
        run(&["--list"]),
        run(&[&ship, "-h"]),
        run(&[&ship, "--help"]),
        run(&[&format!("tools{title}"), "--help"]),
        // Mistakes that quote the command line back.
        run(&[&format!("shap{clear}")]),
        run(&[&ship, &format!("qa{title}")]),
        run(&[&ship, "dev", &format!("extra{bell}")]),
        run(&[&ship, &format!("--bogus{c1}")]),
        run(&[&ship, "--trace", &format!("x{clear}")]),
        run(&[&format!("--color=red{title}")]),
        run(&["--show", &format!("nope{clear}")]),
        run(&["--completions", &format!("zsh{bell}")]),
        jig_cli::argument_error(
            recipe,
            "mode",
            &format!("`x{clear}` is not allowed"),
            Some(&format!("try `fast{title}`")),
            ctx,
        )
        .rendered()
        .to_string(),
        jig_cli::render_error(&format!("cannot read `jig{title}file`:\nno{clear} such file"), ctx),
        jig_cli::equivalent_command(
            recipe,
            &jig_model::Invocation::new([ship.as_str()]).arg("env", format!("dev{title}").as_str()),
            RunFlags::default(),
            ctx,
        ),
    ];
    screens.extend(prompts.frames);
    screens.extend(prompts.committed);
    screens.extend(picker.frames);
    for shell in ["zsh", "fish", "bash"] {
        for words in
            [vec!["jig", ""], vec!["jig", &ship, ""], vec!["jig", &ship, "dev", "--mode", ""], vec!["jig", &ship, "--"]]
        {
            let argv: Vec<std::ffi::OsString> = ["jig", "--complete", shell, &(words.len() - 1).to_string(), "--"]
                .iter()
                .copied()
                .chain(words)
                .map(Into::into)
                .collect();
            let Ok(jig_cli::Action::Complete(request)) = jig_cli::parse(&argv, Some(&schema), ctx) else { panic!() };
            // The protocol's own tabs and newlines are the only control characters allowed.
            screens.push(request.respond(Some(&schema), &choices).replace('\t', " "));
        }
    }
    screens
}

#[test]
fn escape_sequences_from_the_jigfile_or_the_command_line_are_never_printed() {
    let plain = nasty_screens(&ctx(80));
    for screen in &plain {
        assert!(!screen.is_empty());
        let stray: Vec<char> = screen.chars().filter(|c| c.is_control() && *c != '\n').collect();
        assert!(stray.is_empty(), "control characters {stray:?} in:\n{screen:?}");
    }
    // They are replaced visibly, not dropped: the text is still recognisable.
    assert!(plain[4].starts_with("Ship\u{fffd}]0;owned\u{fffd} it\n"), "{}", plain[4]);
    assert!(plain[1].contains("\nOps\u{fffd}[2J\u{fffd}[H:\n"), "{}", plain[1]);
    assert!(plain[4].contains("[possible values: dev\u{fffd}]0;owned\u{fffd}, prod\u{fffd}31m]"), "{}", plain[4]);
    assert!(plain[4].contains("Long\u{fffd}[2J\u{fffd}[H description with a tab\u{fffd}31m."), "{}", plain[4]);
    assert!(plain[6].contains("unknown recipe `shap\u{fffd}[2J\u{fffd}[H`"), "{}", plain[6]);
    // Candidates that carry control characters are not offered at all.
    let completions = plain.iter().rev().take(12).collect::<Vec<_>>();
    assert!(
        completions.iter().all(|c| !c.contains("ship") && !c.contains("fast") && !c.contains("dev")),
        "{completions:#?}"
    );
    // Layout survives: nothing is wider than the terminal.
    for screen in plain.iter().take(6) {
        assert_tidy(screen, 80);
    }

    // With colour on, the only escape sequences are jig's own SGR ones.
    for screen in nasty_screens(&colored_ctx(80)) {
        let stripped = strip_sgr(&screen);
        assert!(!stripped.chars().any(|c| c.is_control() && c != '\n'), "{screen:?}");
    }
}

// --- properties of all output ----------------------------------------------

/// Every screen the demo can produce, with the width it was rendered at.
fn all_screens(make_ctx: fn(usize) -> Context) -> Vec<(usize, String)> {
    let demo = demo();
    let sink = kitchen_sink();
    let mut screens = Vec::new();
    for width in [100, 80, 50] {
        let ctx = make_ctx(width);
        for line in [
            "jig -h",
            "jig --help",
            "jig db -h",
            "jig db --help",
            "jig deploy -h",
            "jig deploy --help",
            "jig test --help",
            "jig --list",
            "jig biuld",
            "jig deploy",
            "jig deploy stagin",
            "jig deploy prod --replcas 3",
            "jig build --dry-run",
            "jig --color sometimes",
        ] {
            screens.push((width, output(Some(&demo), line, &ctx)));
        }
        screens.push((width, output(Some(&sink), "jig convert --help", &ctx)));
        screens.push((width, output(Some(&sink), "jig convert", &ctx)));
        screens.push((width, output(None, "jig --help", &ctx)));
        screens.push((width, output(None, "jig build", &ctx)));
    }
    screens
}

#[test]
fn output_fits_the_width_and_has_no_trailing_whitespace() {
    for (width, screen) in all_screens(ctx) {
        assert_tidy(&screen, width);
        assert!(screen.ends_with('\n') && !screen.ends_with("\n\n"), "screen must end with exactly one newline");
        assert!(!screen.contains("\n\n\n"), "no double blank lines:\n{screen}");
        assert!(!screen.contains('\x1b'), "plain output has no escapes");
    }
}

/// Remove SGR sequences, checking each uses only the 16-colour palette and
/// the bold / dim / underline attributes.
fn strip_sgr(text: &str) -> String {
    const ALLOWED: [&str; 4] = ["0", "1", "2", "4"];
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('\x1b') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let body = after.strip_prefix('[').unwrap_or_else(|| panic!("escape that is not a CSI sequence: {after:.20?}"));
        let end = body.find(|c: char| !(c.is_ascii_digit() || c == ';')).expect("unterminated escape");
        assert_eq!(&body[end..=end], "m", "only SGR sequences are allowed: {:?}", &body[..=end]);
        for param in body[..end].split(';') {
            let colour = param.parse::<u32>().is_ok_and(|n| (30..=37).contains(&n) || (90..=97).contains(&n));
            assert!(ALLOWED.contains(&param) || colour, "SGR parameter `{param}` is not a 16-colour attribute");
        }
        rest = &body[end + 1..];
    }
    out.push_str(rest);
    out
}

#[test]
fn colour_uses_only_the_sixteen_colour_palette() {
    let plain = all_screens(ctx);
    let coloured = all_screens(colored_ctx);
    assert_eq!(plain.len(), coloured.len());
    for ((_, plain), (_, coloured)) in plain.iter().zip(&coloured) {
        assert!(coloured.contains("\x1b["), "coloured output has escapes");
        // Colour changes nothing but the escapes: same text, same layout.
        assert_eq!(&strip_sgr(coloured), plain);
        // Every sequence is closed by a reset before the line ends.
        for line in coloured.lines() {
            let opens = line.matches("\x1b[").count() - line.matches("\x1b[0m").count();
            assert_eq!(opens, line.matches("\x1b[0m").count(), "unbalanced styling in {line:?}");
        }
    }
}

#[test]
fn colour_marks_the_roles() {
    let schema = demo();
    let ctx = colored_ctx(80);
    let help = output(Some(&schema), "jig deploy -h", &ctx);
    assert!(
        help.contains(
            "\x1b[1;32mUsage:\x1b[0m \x1b[1;36mjig deploy\x1b[0m \x1b[36m[OPTIONS]\x1b[0m \x1b[36m<ENV>\x1b[0m\n"
        ),
        "{help:?}"
    );
    assert!(help.contains("\x1b[1;32mOptions:\x1b[0m\n"));
    assert!(help.contains("  \x1b[1;36m-r\x1b[0m, \x1b[1;36m--replicas\x1b[0m \x1b[36m<INT>\x1b[0m"));
    assert!(help.contains("\x1b[2m[default: 2]\x1b[0m"));

    let err = output(Some(&schema), "jig deploy prod --replcas 3", &ctx);
    assert!(
        err.starts_with("\x1b[1;31merror:\x1b[0m unknown option `\x1b[1;33m--replcas\x1b[0m` for recipe `deploy`\n"),
        "{err:?}"
    );
    assert!(
        err.contains("  \x1b[1;32mtip:\x1b[0m a similar option exists: `\x1b[1;32m--replicas\x1b[0m`\n"),
        "{err:?}"
    );
    assert!(err.contains("For more information, try `\x1b[1;36mjig deploy --help\x1b[0m`.\n"), "{err:?}");
}

#[test]
fn stdout_and_stderr_are_styled_independently() {
    let schema = demo();
    let piped_stdout = Context { err: jig_cli::Styling::colored(), ..ctx(80) };
    assert!(!output(Some(&schema), "jig deploy -h", &piped_stdout).contains('\x1b'), "help goes to stdout");
    assert!(output(Some(&schema), "jig deploy", &piped_stdout).contains('\x1b'), "errors go to stderr");
    let piped_stderr = Context { out: jig_cli::Styling::colored(), ..ctx(80) };
    assert!(output(Some(&schema), "jig deploy -h", &piped_stderr).contains('\x1b'));
    assert!(!output(Some(&schema), "jig deploy", &piped_stderr).contains('\x1b'));
}
