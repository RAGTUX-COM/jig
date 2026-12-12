//! Prints every kind of output the CLI produces for the demo fixture, so the
//! look can be judged by eye:
//!
//! ```text
//! cargo run -p jig-cli --example preview -- --color always
//! cargo run -p jig-cli --example preview -- --width 50 help errors
//! ```
//!
//! Sections: `help`, `list`, `errors`, `diagnostics`, `run`, `prompts`,
//! `completions` (all by default).
//!
//! With `jig` as the first argument it behaves like the real binary would
//! against the demo fixture, so that the interactive parts can be tried on
//! a real terminal and completion scripts can call back into it:
//!
//! ```text
//! cargo run -p jig-cli --example preview -- jig --choose
//! cargo run -p jig-cli --example preview -- jig deploy
//! cargo run -p jig-cli --example preview -- jig --completions zsh
//! ```

#[path = "../tests/common/mod.rs"]
mod common;

use jig_cli::{
    Action, CliErrorKind, ColorChoice, ConfirmInput, Context, PromptOutcome, RunFlags, Styling, TerminalSink,
    render_diagnostics,
};
use jig_model::{ConfirmRequest, Diagnostic, EventSink, Invocation, RunEvent, SourceMap, Span, StepId, StepStatus};
use std::ffi::OsString;
use std::io::IsTerminal;
use std::path::PathBuf;

/// The values of the demo's one `choices(...)` parameter.
fn demo_choices(recipe: &[String], param: &str) -> Result<Vec<String>, String> {
    // For trying awkward values by hand: one per line.
    if let Ok(values) = std::env::var("JIG_PREVIEW_CHOICES") {
        return Ok(values.lines().map(str::to_string).collect());
    }
    match (recipe, param) {
        ([name], "branch") if name == "deploy" => Ok(vec!["main".into(), "develop".into()]),
        _ => Err(format!("no choices for `{param}`")),
    }
}

/// What a binary does with this crate, against the demo fixture instead of
/// a loaded jigfile, and printing the invocation instead of running it.
fn act_as_jig(argv: Vec<OsString>) -> i32 {
    let early = jig_cli::early_args(&argv);
    let ctx = Context { cwd: Some(PathBuf::from(common::DEMO_DIR)), ..Context::from_env(early.color) };
    let schema = common::demo();
    let run = |invocation: Invocation, flags: RunFlags| {
        println!("would run {invocation:?} with {flags:?}");
        0
    };
    // A parse result, or the outcome of prompting for what was missing.
    let finish = |result: Result<Action, jig_cli::CliError>| match result {
        Ok(Action::Run { invocation, flags }) => run(invocation, flags),
        Ok(other) => {
            println!("{other:?}");
            0
        }
        Err(err) => {
            if let CliErrorKind::MissingArguments { recipe, invocation, missing, flags } = err.kind()
                && let Some(recipe) = schema.recipe(recipe)
            {
                match jig_cli::prompt_missing_with(recipe, invocation.clone(), missing, *flags, &demo_choices, &ctx) {
                    PromptOutcome::Completed(invocation) => return run(invocation, *flags),
                    PromptOutcome::Cancelled => return 130,
                    PromptOutcome::NotInteractive => {}
                }
            }
            eprint!("{err}");
            err.exit_code()
        }
    };
    match jig_cli::parse(&argv, Some(&schema), &ctx) {
        Ok(Action::Print(text)) => {
            print!("{text}");
            0
        }
        Ok(Action::Complete(request)) => {
            print!("{}", request.respond(Some(&schema), &demo_choices));
            0
        }
        Ok(Action::Completions(shell)) => match jig_cli::render_completion_script(&shell, &ctx) {
            Ok(script) => {
                print!("{script}");
                0
            }
            Err(err) => {
                eprint!("{err}");
                err.exit_code()
            }
        },
        Ok(Action::Choose { flags }) => match jig_cli::choose_recipe(&schema, &ctx) {
            Some(path) => finish(jig_cli::parse_recipe(&schema, &path, flags, &ctx)),
            None => 130,
        },
        other => finish(other),
    }
}

fn main() {
    let mut argv: Vec<OsString> = std::env::args_os().skip(1).collect();
    if argv.first().is_some_and(|a| a == "jig") {
        std::process::exit(act_as_jig(std::mem::take(&mut argv)));
    }
    if argv.first().is_some_and(|a| a == "confirm") {
        // The `[confirm]` prompt on the real terminal. With a number, the
        // run is cancelled after that many milliseconds, as a signal
        // handler in the binary would do; the prompt must then give up
        // without a key being pressed.
        let ctx = Context::from_env(ColorChoice::Auto);
        let token = jig_model::CancelToken::new();
        if let Some(ms) = argv.get(1).and_then(|a| a.to_str()).and_then(|a| a.parse::<u64>().ok()) {
            let token = token.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(ms));
                token.cancel();
            });
        }
        let mut sink = TerminalSink::new(&ctx, RunFlags::default()).cancel(token.clone());
        let confirmed =
            sink.confirm(&ConfirmRequest { recipe: vec!["deploy".into()], message: "Deploy 1.4.2 to prod?".into() });
        println!("confirmed={confirmed} cancelled={}", token.is_cancelled());
        return;
    }
    let mut color = ColorChoice::Auto;
    let mut width = None;
    let mut sections: Vec<String> = Vec::new();
    let mut args = argv.into_iter().map(|a| a.to_string_lossy().into_owned());
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--color" => color = args.next().and_then(|v| v.parse().ok()).unwrap_or(ColorChoice::Auto),
            "--width" => width = args.next().and_then(|v| v.parse().ok()),
            other => sections.push(other.to_string()),
        }
    }
    // Everything is printed to stdout here, so one decision covers both.
    let styling = Styling::resolve(color, std::io::stdout().is_terminal(), |name| std::env::var(name).ok());
    let detected = Context::from_env(color);
    let ctx = Context {
        out: styling,
        err: styling,
        width: width.unwrap_or(detected.width),
        cwd: Some(PathBuf::from(common::DEMO_DIR)),
        ..detected
    };
    let wanted = |name: &str| sections.is_empty() || sections.iter().any(|s| s == name);

    let schema = common::demo();
    let command = |line: &str| {
        banner(&ctx, &format!("$ {line}"));
        match jig_cli::parse(&common::argv(line), Some(&schema), &ctx) {
            Ok(Action::Print(text)) => print!("{text}"),
            Ok(action) => println!("{action:?}"),
            Err(err) => print!("{err}"),
        }
    };

    if wanted("help") {
        command("jig --help");
        command("jig -h");
        command("jig db -h");
        command("jig deploy -h");
        command("jig deploy --help");
        command("jig test --help");
        command("jig db migrate --help");
        banner(&ctx, "$ jig --help   (no jigfile)");
        match jig_cli::parse(&common::argv("jig --help"), None, &ctx) {
            Ok(Action::Print(text)) => print!("{text}"),
            other => println!("{other:?}"),
        }
    }
    if wanted("list") {
        command("jig --list");
        command("jig --list db");
    }
    if wanted("errors") {
        command("jig biuld");
        command("jig migrate");
        command("jig db migrat");
        command("jig deploy");
        command("jig deploy qa");
        command("jig deploy prod --replcas 3");
        command("jig deploy prod --replicas 40");
        command("jig deploy prod --replicas");
        command("jig build --dry-run");
        command("jig build --release false");
        command("jig --relase build");
        command("jig --colour always");
        command("jig --color sometimes build");
        command("jig db --dry-run migrate");
        command("jig --list --dump");
        banner(&ctx, "$ jig deploy prod --branch feature   (found by the engine)");
        let deploy = schema.recipe(&["deploy"]).expect("demo has deploy");
        let found = jig_cli::argument_error(
            deploy,
            "branch",
            "`feature` is not one of the allowed values",
            Some("expected one of main, develop"),
            &ctx,
        );
        print!("{found}");
        banner(&ctx, "$ jig build   (no jigfile)");
        if let Err(err) = jig_cli::parse(&common::argv("jig build"), None, &ctx) {
            print!("{err}");
        }
    }
    if wanted("diagnostics") {
        banner(&ctx, "diagnostics");
        let (sources, diagnostics) = sample_diagnostics();
        print!("{}", render_diagnostics(&sources, &diagnostics, &ctx));
    }
    if wanted("prompts") {
        prompts(&ctx);
    }
    if wanted("completions") {
        completions(&ctx);
    }
    if wanted("run") {
        banner(&ctx, "$ jig --trace deploy prod   (then a failure)");
        let flags = RunFlags { trace: true, ..RunFlags::default() };
        let answer: Box<dyn std::io::BufRead + Send> = Box::new(std::io::Cursor::new(b"y\n".to_vec()));
        let mut sink =
            TerminalSink::with_writer(std::io::stdout(), &ctx, flags).confirm_input(ConfirmInput::Reader(answer));
        let confirmed =
            sink.confirm(&ConfirmRequest { recipe: vec!["deploy".into()], message: "Deploy 1.4.2 to prod?".into() });
        println!("y");
        assert!(confirmed);
        let steps: [(&[&str], &str, StepStatus); 3] = [
            (&["build"], "echo \"building 1.4.2 for $target\" --release", StepStatus::Success),
            (&["test"], "echo testing --jobs 8", StepStatus::Success),
            (
                &["deploy"],
                "echo \"deploying to $env on main\" --replicas 2\nif [ -n \"$token\" ]; then echo \"token supplied\"; fi",
                StepStatus::Failed { code: 2 },
            ),
        ];
        for (i, (recipe, script, status)) in steps.iter().enumerate() {
            let step = StepId(i as u32);
            let recipe = recipe.iter().map(|s| s.to_string()).collect();
            sink.event(RunEvent::StepStarted { step, recipe, script: script.to_string(), values: Vec::new() });
            sink.event(RunEvent::StepFinished { step, status: status.clone(), duration_ms: 12 });
        }
        sink.event(RunEvent::RunFinished { status: StepStatus::Failed { code: 2 }, duration_ms: 40 });

        banner(&ctx, "$ jig clean </dev/null   (confirmation without a terminal)");
        let mut sink = TerminalSink::with_writer(std::io::stdout(), &ctx, RunFlags::default());
        sink.confirm(&ConfirmRequest { recipe: vec!["clean".into()], message: String::new() });
    }
}

/// Frames of the interactive prompts, produced by scripted key presses.
fn prompts(ctx: &Context) {
    let schema = common::demo();
    let size = (ctx.width, 16);
    let show = |title: &str, frame: &str| {
        banner(ctx, title);
        println!("{frame}");
    };

    let (_, picker) = jig_cli::scripted::choose_recipe(&schema, ctx, size, b"");
    show("$ jig --choose", &picker.frames[0]);
    let (_, picker) = jig_cli::scripted::choose_recipe(&schema, ctx, size, b"dbm");
    show("$ jig --choose   (after typing `dbm`)", &picker.frames[3]);

    let deploy = schema.recipe(&["deploy"]).expect("demo has deploy");
    let missing = ["env".to_string()];
    let ask = |input: &[u8]| {
        jig_cli::scripted::prompt_missing(
            deploy,
            Invocation::new(["deploy"]),
            &missing,
            RunFlags::default(),
            &demo_choices,
            ctx,
            size,
            input,
        )
        .1
    };
    show("$ jig deploy   (a required argument is missing)", &ask(b"").frames[0]);
    show("$ jig deploy   (after typing `st`)", &ask(b"st").frames[2]);
    banner(ctx, "$ jig deploy   (after choosing)");
    for line in ask(b"st\r").committed {
        println!("{line}");
    }

    use common::{ParamExt, RecipeExt};
    let release = common::recipe(
        "release",
        1,
        vec![
            common::pos("version", jig_model::Type::String).doc("Version to tag"),
            common::opt("replicas", Some('r'), common::int(Some(1), Some(16))).doc("Instances to run"),
            common::opt("token", None, jig_model::Type::Secret).doc("API token"),
            common::opt("notes", None, common::list(common::path(jig_model::PathKind::File))).doc("Release notes"),
            common::opt("targets", None, common::list(common::one_of(&["linux", "macos", "windows"]))).doc("Platforms"),
            common::pos("draft", jig_model::Type::Bool).doc("Publish as a draft"),
        ],
    )
    .doc("Cut a release");
    let all: Vec<String> = release.params.iter().map(|p| p.name.clone()).collect();
    let ask = |input: &[u8]| {
        jig_cli::scripted::prompt_missing(
            &release,
            Invocation::new(["release"]),
            &all,
            RunFlags::default(),
            &demo_choices,
            ctx,
            size,
            input,
        )
        .1
    };
    let last = |input: &[u8]| ask(input).frames.last().cloned().unwrap_or_default();
    show("$ jig release   (text)", &last(b"1.4"));
    show("$ jig release   (a value that does not fit)", &last(b"1.4.2\r40\r"));
    show("$ jig release   (a secret)", &last(b"1.4.2\r4\rs3cr3t"));
    show("$ jig release   (a list, one per line)", &last(b"1.4.2\r4\rs3cr3t\rCHANGES.md\rdocs/notes.md\rREAD"));
    show("$ jig release   (several of a fixed set)", &last(b"1.4.2\r4\rs3cr3t\rCHANGES.md\r\r \x1b[B\x1b[B "));
    show("$ jig release   (yes or no)", &last(b"1.4.2\r4\rs3cr3t\rCHANGES.md\r\r \x1b[B\x1b[B \r"));
    banner(ctx, "$ jig release   (all answered)");
    for line in ask(b"1.4.2\r4\rs3cr3t\rCHANGES.md\r\r \x1b[B\x1b[B \ry").committed {
        println!("{line}");
    }
    banner(ctx, "$ jig release   (Esc)");
    for line in ask(b"1.4.2\r\x1b").committed {
        println!("{line}");
    }
}

/// What the completion scripts get back from `jig --complete`.
fn completions(ctx: &Context) {
    let schema = common::demo();
    for line in [
        "zsh 1 -- jig d",
        "zsh 2 -- jig deploy ",
        "fish 3 -- jig deploy prod --",
        "zsh 3 -- jig db migrate --env=",
        "bash 5 -- jig db migrate --env = st",
        "bash 4 -- jig deploy prod --config ",
        "zsh 1 -- jig --co",
    ] {
        banner(ctx, &format!("$ jig --complete {line}"));
        let mut argv = common::argv(&format!("jig --complete {line}"));
        if line.ends_with(' ') {
            argv.push(OsString::new());
        }
        if let Ok(Action::Complete(request)) = jig_cli::parse(&argv, Some(&schema), ctx) {
            print!("{}", request.respond(Some(&schema), &demo_choices));
        }
    }
    banner(ctx, "$ jig --completions bash");
    print!("{}", jig_cli::render_completion_script("bash", ctx).expect("bash is supported"));
}

fn banner(ctx: &Context, title: &str) {
    let rule = "─".repeat(ctx.width.saturating_sub(title.chars().count() + 4));
    println!("\n{}", ctx.out.paint(jig_cli::Role::Dim, &format!("── {title} {rule}")));
}

fn sample_diagnostics() -> (SourceMap, Vec<Diagnostic>) {
    let mut sources = SourceMap::new();
    let text = "\
# Demo with mistakes

[grup(\"deploy\")]
deploy(env: \"dev\" | \"prod\", env: string, --replicas -r: int(1..16) = 32):
\t./deploy.sh {{envv}}

café(名前: string, --jobs: int = \"four\"):
    echo {{名前}}

build(
    --release,
    --target: string
    --jobs: int,
):
    cargo build
";
    let file = sources.add(PathBuf::from(common::DEMO_DIR).join("jigfile"), text);
    let at = |needle: &str, nth: usize| {
        let start = text.match_indices(needle).nth(nth).map(|(i, _)| i).expect("needle in sample");
        Span::new(file, start, start + needle.len())
    };
    let diagnostics = vec![
        Diagnostic::error("unknown attribute `grup`")
            .with_label(at("grup", 0), "not an attribute")
            .with_help("did you mean `group`?"),
        Diagnostic::error("duplicate parameter `env`")
            .with_label(at("env", 1), "declared again here")
            .with_label(at("env", 0), "first declared here"),
        Diagnostic::error("default value is out of range")
            .with_label(at("32", 0), "32 is not between 1 and 16")
            .with_label(at("int(1..16)", 0), "the type allows 1 to 16"),
        Diagnostic::error("unknown variable `envv`")
            .with_label(at("envv", 0), "not defined")
            .with_help("did you mean `env`?")
            .with_note("variables are module-scoped; parameters are visible in the body"),
        Diagnostic::error("mismatched types")
            .with_label(at("\"four\"", 0), "expected an integer, found a string")
            .with_label(at("int", 1), "because of this type"),
        Diagnostic::error("expected `,` or `)` between parameters")
            .with_label(at("build(\n    --release,\n    --target: string", 0), "in this parameter list")
            .with_help("add a `,` after `--target: string`"),
        Diagnostic::warning("recipe `café` has no doc comment").with_label(at("café", 0), ""),
        Diagnostic::error("unexpected end of file").with_label(Span::empty(file, text.len()), "expected a recipe body"),
    ];
    (sources, diagnostics)
}
