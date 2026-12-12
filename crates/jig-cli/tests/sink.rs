//! What the terminal sink prints for each kind of run.

mod common;

use jig_cli::{ConfirmInput, Context, RunFlags, TerminalSink};
use jig_model::{CancelToken, ConfirmRequest, EventSink, RunEvent, StepId, StepStatus, Stream};
use std::io::Cursor;

fn sink(flags: RunFlags) -> TerminalSink<Vec<u8>> {
    TerminalSink::with_writer(Vec::new(), &Context::plain(80), flags)
}

fn text(sink: TerminalSink<Vec<u8>>) -> String {
    String::from_utf8(sink.into_writer()).unwrap()
}

fn started(step: u32, recipe: &[&str], script: &str) -> RunEvent {
    RunEvent::StepStarted {
        step: StepId(step),
        recipe: recipe.iter().map(|s| s.to_string()).collect(),
        script: script.to_string(),
        values: Vec::new(),
    }
}

fn finished(step: u32, status: StepStatus) -> RunEvent {
    RunEvent::StepFinished { step: StepId(step), status, duration_ms: 5 }
}

fn run_finished(status: StepStatus) -> RunEvent {
    RunEvent::RunFinished { status, duration_ms: 9 }
}

/// Feed a whole run to a sink and return what it printed.
fn run(flags: RunFlags, events: Vec<RunEvent>) -> String {
    let mut sink = sink(flags);
    events.into_iter().for_each(|e| sink.event(e));
    text(sink)
}

fn answering(flags: RunFlags, answer: &str) -> TerminalSink<Vec<u8>> {
    sink(flags).confirm_input(ConfirmInput::Reader(Box::new(Cursor::new(answer.as_bytes().to_vec()))))
}

fn deploy_request() -> ConfirmRequest {
    ConfirmRequest { recipe: vec!["deploy".into()], message: "Deploy 1.4.2 to prod?".into() }
}

const QUIET: RunFlags = RunFlags { dry_run: false, trace: false, quiet: true, yes: false };
const TRACE: RunFlags = RunFlags { dry_run: false, trace: true, quiet: false, yes: false };
const DRY_RUN: RunFlags = RunFlags { dry_run: true, trace: false, quiet: false, yes: false };
const YES: RunFlags = RunFlags { dry_run: false, trace: false, quiet: false, yes: true };

#[test]
fn success_prints_a_header_per_step() {
    let events = vec![
        started(0, &["build"], "cargo build"),
        finished(0, StepStatus::Success),
        started(1, &["db", "migrate"], "echo migrating"),
        finished(1, StepStatus::Success),
        run_finished(StepStatus::Success),
    ];
    assert_eq!(run(RunFlags::default(), events.clone()), "▸ build\n▸ db migrate\n");
    assert_eq!(run(QUIET, events), "");
}

#[test]
fn failure_names_the_recipe_and_exit_code_once() {
    let events = vec![
        started(0, &["build"], "cargo build"),
        finished(0, StepStatus::Success),
        started(1, &["db", "migrate"], "exit 2"),
        finished(1, StepStatus::Failed { code: 2 }),
        run_finished(StepStatus::Failed { code: 2 }),
    ];
    assert_eq!(
        run(RunFlags::default(), events.clone()),
        "▸ build\n▸ db migrate\nerror: recipe `db migrate` failed with exit code 2\n"
    );
    // Quiet drops the headers, never the error.
    assert_eq!(run(QUIET, events), "error: recipe `db migrate` failed with exit code 2\n");
}

#[test]
fn signals_are_named() {
    let killed = |signal: i32| {
        run(
            RunFlags::default(),
            vec![
                started(0, &["serve"], "sleep 100"),
                finished(0, StepStatus::Signaled { signal }),
                run_finished(StepStatus::Signaled { signal }),
            ],
        )
    };
    assert_eq!(killed(15), "▸ serve\nerror: recipe `serve` was terminated by signal 15 (SIGTERM)\n");
    assert_eq!(killed(9), "▸ serve\nerror: recipe `serve` was terminated by signal 9 (SIGKILL)\n");
    assert_eq!(killed(2), "▸ serve\nerror: recipe `serve` was terminated by signal 2 (SIGINT)\n");
    assert_eq!(killed(64), "▸ serve\nerror: recipe `serve` was terminated by signal 64\n");
}

#[test]
fn errors_carry_their_message() {
    // A step that could not start.
    let out = run(
        RunFlags::default(),
        vec![
            started(0, &["deploy"], ""),
            finished(0, StepStatus::Error { message: "path `deploy.toml` does not exist".into() }),
            run_finished(StepStatus::Error { message: "path `deploy.toml` does not exist".into() }),
        ],
    );
    assert_eq!(out, "▸ deploy\nerror: recipe `deploy` could not run: path `deploy.toml` does not exist\n");

    // A run that failed before any step started.
    let out = run(
        RunFlags::default(),
        vec![run_finished(StepStatus::Error { message: "unknown variable `versoin`".into() })],
    );
    assert_eq!(out, "error: unknown variable `versoin`\n");
    let out = run(QUIET, vec![run_finished(StepStatus::Failed { code: 3 })]);
    assert_eq!(out, "error: the run failed with exit code 3\n");
}

#[test]
fn cancellation() {
    let out = run(
        RunFlags::default(),
        vec![
            started(0, &["serve"], "sleep 100"),
            finished(0, StepStatus::Cancelled),
            run_finished(StepStatus::Cancelled),
        ],
    );
    assert_eq!(out, "▸ serve\nerror: recipe `serve` was cancelled\n");
    assert_eq!(run(RunFlags::default(), vec![run_finished(StepStatus::Cancelled)]), "error: the run was cancelled\n");
}

#[test]
fn trace_prints_each_script_under_its_header() {
    let script = "set -x\n\nif true; then\n  cargo build\nfi\n";
    let events = vec![
        started(0, &["check"], ""),
        finished(0, StepStatus::Success),
        started(1, &["build"], script),
        finished(1, StepStatus::Success),
        run_finished(StepStatus::Success),
    ];
    assert_eq!(
        run(TRACE, events.clone()),
        "▸ check\n▸ build\n  set -x\n\n  if true; then\n    cargo build\n  fi\n",
        "a recipe without a body has nothing to trace"
    );
    // Without trace the script is not shown.
    assert_eq!(run(RunFlags::default(), events.clone()), "▸ check\n▸ build\n");
    // Quiet and trace together: just the scripts.
    assert_eq!(run(RunFlags { quiet: true, ..TRACE }, events), "set -x\n\nif true; then\n  cargo build\nfi\n");
}

#[test]
fn dry_run_prints_scripts_and_says_so() {
    let events = vec![
        started(0, &["build"], "cargo build --release"),
        finished(0, StepStatus::Success),
        started(1, &["deploy"], "./deploy prod\n./notify"),
        finished(1, StepStatus::Success),
        run_finished(StepStatus::Success),
    ];
    assert_eq!(
        run(DRY_RUN, events),
        "▸ build (dry run)\n  cargo build --release\n▸ deploy (dry run)\n  ./deploy prod\n  ./notify\n"
    );
}

fn started_with(step: u32, recipe: &[&str], script: &str, values: &[(&str, &str)]) -> RunEvent {
    RunEvent::StepStarted {
        step: StepId(step),
        recipe: recipe.iter().map(|s| s.to_string()).collect(),
        script: script.to_string(),
        values: values
            .iter()
            .map(|(name, value)| jig_model::ScriptValue { name: name.to_string(), value: value.to_string() })
            .collect(),
    }
}

#[test]
fn interpolated_values_are_listed_under_the_script() {
    let script = "deploy \"${__jig_env}\" \"${__jig_1}\"";
    let values = [("__jig_env", "prod"), ("__jig_1", "it's two\nlines \x1b[31m")];
    let events = || vec![started_with(0, &["deploy"], script, &values), run_finished(StepStatus::Success)];
    let listed = "__jig_env=prod\n    __jig_1='it'\\''s two\u{fffd}lines \u{fffd}[31m'\n";
    assert_eq!(
        run(DRY_RUN, events()),
        format!("▸ deploy (dry run)\n  {script}\n  with:\n    {listed}"),
        "quoted like shell words, control characters replaced"
    );
    assert_eq!(run(TRACE, events()), format!("▸ deploy\n  {script}\n  with:\n    {listed}"));
    // Quiet output is only the script, so the values are comments in it.
    assert_eq!(
        run(RunFlags { quiet: true, ..DRY_RUN }, events()),
        format!("{script}\n# with:\n#   {}", listed.replace("\n    ", "\n#   "))
    );
    // Not shown when the script is not.
    assert_eq!(run(RunFlags::default(), events()), "▸ deploy\n");
}

#[test]
fn ascii_marker_when_the_locale_is_not_utf8() {
    let ctx = Context { unicode: false, ..Context::plain(80) };
    let mut sink = TerminalSink::with_writer(Vec::new(), &ctx, RunFlags::default());
    sink.event(started(0, &["build"], "cargo build"));
    assert_eq!(text(sink), "> build\n");
}

#[test]
fn colour() {
    let mut sink = TerminalSink::with_writer(Vec::new(), &Context::colored(80), TRACE);
    sink.event(started(0, &["build"], "cargo build"));
    sink.event(finished(0, StepStatus::Failed { code: 101 }));
    assert_eq!(
        text(sink),
        "\x1b[1;36m▸\x1b[0m \x1b[1mbuild\x1b[0m\n  \x1b[2mcargo build\x1b[0m\n\
         \x1b[1;31merror:\x1b[0m recipe `\x1b[1mbuild\x1b[0m` failed with exit code 101\n"
    );
}

#[test]
fn captured_stderr_is_passed_through() {
    let mut sink = sink(RunFlags::default());
    sink.event(started(0, &["build"], "cargo build"));
    sink.event(RunEvent::Output { step: StepId(0), stream: Stream::Stderr, data: "warning: unused\n".into() });
    assert_eq!(text(sink), "▸ build\nwarning: unused\n");
}

#[test]
fn yes_confirms_without_asking() {
    let mut sink = sink(YES);
    assert!(sink.confirm(&deploy_request()));
    assert_eq!(text(sink), "");
}

#[test]
fn confirm_prompts_and_reads_the_answer() {
    for answer in ["y\n", "Y\n", "yes\n", " YES \n"] {
        let mut sink = answering(RunFlags::default(), answer);
        assert!(sink.confirm(&deploy_request()), "answer {answer:?}");
        assert_eq!(text(sink), "Deploy 1.4.2 to prod? [y/N] ");
    }
}

#[test]
fn declining_says_that_nothing_ran() {
    // The typed answer's newline is echoed by the terminal, so the note
    // starts on a line of its own there.
    for answer in ["n\n", "\n", "maybe\n", "no\n"] {
        let mut sink = answering(RunFlags::default(), answer);
        assert!(!sink.confirm(&deploy_request()), "answer {answer:?}");
        assert_eq!(text(sink), "Deploy 1.4.2 to prod? [y/N] recipe `deploy` was not run\n");
    }
    // End of input declines too, after finishing the prompt's line.
    let mut sink = answering(RunFlags::default(), "");
    assert!(!sink.confirm(&deploy_request()));
    assert_eq!(text(sink), "Deploy 1.4.2 to prod? [y/N] \nrecipe `deploy` was not run\n");
    // Quiet does not hide it: it is the only explanation of the exit status.
    let mut sink = answering(QUIET, "n\n");
    assert!(!sink.confirm(&deploy_request()));
    assert!(text(sink).ends_with("recipe `deploy` was not run\n"));
    // Dimmed, not an error.
    let mut sink = TerminalSink::with_writer(Vec::new(), &Context::colored(80), RunFlags::default())
        .confirm_input(ConfirmInput::Reader(Box::new(Cursor::new(b"n\n".to_vec()))));
    assert!(!sink.confirm(&deploy_request()));
    assert!(text(sink).ends_with("\x1b[2mrecipe `deploy` was not run\x1b[0m\n"));
}

#[test]
fn confirm_has_a_default_question() {
    let mut sink = answering(RunFlags::default(), "y\n");
    assert!(sink.confirm(&ConfirmRequest { recipe: vec!["db".into(), "reset".into()], message: String::new() }));
    assert_eq!(text(sink), "Run `db reset`? [y/N] ");
}

#[test]
fn confirm_declines_without_a_terminal_and_says_how_to_proceed() {
    let mut sink = sink(RunFlags::default());
    assert!(!sink.confirm(&deploy_request()));
    assert_eq!(
        text(sink),
        "error: recipe `deploy` asks for confirmation, but stdin is not a terminal\n\n  \
         tip: pass `--yes` (or `-y`) before the recipe name to answer yes in advance\n"
    );
    // Quiet does not hide it.
    let mut sink = TerminalSink::with_writer(Vec::new(), &Context::plain(80), QUIET);
    assert!(!sink.confirm(&deploy_request()));
    assert!(text(sink).starts_with("error: recipe `deploy` asks for confirmation"));
}

#[test]
fn a_declined_run_is_not_reported_as_a_failure_again() {
    let not_confirmed = StepStatus::Error { message: "recipe `deploy` was not confirmed".into() };
    for status in [StepStatus::Cancelled, not_confirmed.clone()] {
        let mut sink = answering(RunFlags::default(), "n\n");
        assert!(!sink.confirm(&deploy_request()));
        sink.event(run_finished(status));
        assert_eq!(text(sink), "Deploy 1.4.2 to prod? [y/N] recipe `deploy` was not run\n");
    }
    // Also when the engine reports it for the step as well as for the run.
    let mut sink = answering(RunFlags::default(), "n\n");
    assert!(!sink.confirm(&deploy_request()));
    sink.event(started(0, &["deploy"], ""));
    sink.event(finished(0, not_confirmed.clone()));
    sink.event(run_finished(not_confirmed));
    assert_eq!(text(sink), "Deploy 1.4.2 to prod? [y/N] recipe `deploy` was not run\n▸ deploy\n");
}

#[test]
fn a_cancelled_run_does_not_wait_at_the_prompt() {
    // Cancelled before the question: nothing is asked, nothing is printed.
    let token = CancelToken::new();
    token.cancel();
    let mut sink = answering(RunFlags::default(), "y\n").cancel(token.clone());
    assert!(!sink.confirm(&deploy_request()), "a cancelled run is not confirmed, whatever is typed");
    // Whoever cancelled reports it; the sink adds nothing.
    sink.event(run_finished(StepStatus::Cancelled));
    assert_eq!(text(sink), "");
    // `--yes` needs no question and so no waiting.
    let mut sink = answering(YES, "").cancel(token);
    assert!(sink.confirm(&deploy_request()));

    // A token that is not cancelled changes nothing.
    let mut sink = answering(RunFlags::default(), "y\n").cancel(CancelToken::new());
    assert!(sink.confirm(&deploy_request()));
    assert_eq!(text(sink), "Deploy 1.4.2 to prod? [y/N] ");
}

#[test]
fn messages_cannot_drive_the_terminal() {
    let mut sink = sink(TRACE);
    sink.event(started(0, &["de\x1b[2Jploy"], "echo \x1b]0;owned\x07\n\tprintf '\\a'\r\n"));
    sink.event(finished(0, StepStatus::Error { message: "no \x1b[31m such\nfile `x\x07`\n".into() }));
    assert_eq!(
        text(sink),
        "▸ de\u{fffd}[2Jploy\n  echo \u{fffd}]0;owned\u{fffd}\n      printf '\\a'\n\
         error: recipe `de\u{fffd}[2Jploy` could not run: no \u{fffd}[31m such\nfile `x\u{fffd}`\n"
    );
    let mut sink = answering(RunFlags::default(), "y\n");
    sink.confirm(&ConfirmRequest { recipe: vec!["x".into()], message: "Really\x1b[2J?\x07".into() });
    assert_eq!(text(sink), "Really\u{fffd}[2J?\u{fffd} [y/N] ");
}

#[test]
fn a_confirmed_run_proceeds_normally() {
    let mut sink = answering(TRACE, "y\n");
    assert!(sink.confirm(&deploy_request()));
    sink.event(started(0, &["deploy"], "./deploy prod"));
    sink.event(finished(0, StepStatus::Failed { code: 1 }));
    sink.event(run_finished(StepStatus::Failed { code: 1 }));
    assert_eq!(
        text(sink),
        "Deploy 1.4.2 to prod? [y/N] ▸ deploy\n  ./deploy prod\nerror: recipe `deploy` failed with exit code 1\n",
        "the typed answer's newline is echoed by the terminal, not by jig"
    );
}

#[test]
fn the_sink_is_usable_as_a_trait_object_across_threads() {
    fn assert_send<T: Send>() {}
    assert_send::<TerminalSink<Vec<u8>>>();
    assert_send::<TerminalSink>();
    let mut sink = sink(RunFlags::default());
    let dynamic: &mut dyn EventSink = &mut sink;
    dynamic.event(started(0, &["build"], ""));
    assert_eq!(text(sink), "▸ build\n");
}
