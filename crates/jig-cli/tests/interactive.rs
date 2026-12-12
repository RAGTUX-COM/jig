//! The prompts for missing arguments and the recipe picker, driven by
//! scripted key presses instead of a terminal.
//!
//! `jig_cli::scripted` runs the same code as the real thing, but reads
//! keys from a byte string (as a terminal would send them) and records
//! every frame that would be drawn and every line left on screen.

mod common;

use common::*;
use jig_cli::scripted::{self, Transcript};
use jig_cli::{Action, CliErrorKind, Context, PromptOutcome, RunFlags, equivalent_command, parse_recipe};
use jig_model::schema::{RecipeSchema, Schema};
use jig_model::{Invocation, PathKind, Type, Value};

const SIZE: (usize, usize) = (80, 24);
const DOWN: &str = "\x1b[B";
const UP: &str = "\x1b[A";
const ESC: &str = "\x1b";
const CTRL_C: &str = "\x03";
const CTRL_D: &str = "\x04";
const CTRL_U: &str = "\x15";

fn branches(_recipe: &[String], param: &str) -> Result<Vec<String>, String> {
    match param {
        "branch" => Ok(vec!["main".into(), "develop".into()]),
        _ => Err("no choices".into()),
    }
}

fn no_choices(_recipe: &[String], _param: &str) -> Result<Vec<String>, String> {
    Err("the choices command failed".into())
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| n.to_string()).collect()
}

/// Prompt for `missing` parameters of `recipe` while `input` is typed.
fn prompt(recipe: &RecipeSchema, invocation: Invocation, missing: &[&str], input: &str) -> (PromptOutcome, Transcript) {
    scripted::prompt_missing(
        recipe,
        invocation,
        &names(missing),
        RunFlags::default(),
        &branches,
        &ctx(80),
        SIZE,
        input.as_bytes(),
    )
}

fn completed(outcome: PromptOutcome) -> Invocation {
    match outcome {
        PromptOutcome::Completed(invocation) => invocation,
        other => panic!("expected a completed invocation, got {other:?}"),
    }
}

/// A recipe with one required parameter of every kind.
fn publish() -> RecipeSchema {
    recipe(
        "publish",
        1,
        vec![
            pos("channel", one_of(&["stable", "beta", "nightly"])).doc("Release channel"),
            pos("count", int(Some(1), Some(16))).doc("How many mirrors"),
            pos("strict", Type::Bool).doc("Fail on warnings"),
            opt("file", Some('f'), path(PathKind::File)).doc("Release notes"),
            opt("key", None, Type::Secret).doc("Signing key"),
            opt("tags", Some('t'), list(Type::String)).doc("Tags to apply"),
            opt("targets", None, list(one_of(&["linux", "macos", "windows"]))).doc("Platforms to build"),
            opt("branch", None, Type::Choices { source: "`git branch`".into() }).doc("Branch to release from"),
            opt("ratio", None, float(Some(0.0), Some(1.0))),
            flag("verbose"),
        ],
    )
}

const ALL: [&str; 9] = ["channel", "count", "strict", "file", "key", "tags", "targets", "branch", "ratio"];

// --- one question at a time ------------------------------------------------

#[test]
fn an_enum_is_a_list_to_pick_from() {
    let demo = demo();
    let deploy = demo.recipe(&["deploy"]).unwrap();
    let given = Invocation::new(["deploy"]).arg("replicas", 3i64);
    let (outcome, shown) = prompt(deploy, given.clone(), &["env"], &format!("{DOWN}{DOWN}\r"));
    assert_eq!(completed(outcome), given.arg("env", "prod"));
    assert_eq!(
        shown.frames[0],
        "\
? env  Target environment
❯ dev
  staging
  prod
  ↑↓ move · enter select · type to filter · esc cancel"
    );
    assert_eq!(shown.frames[2].lines().nth(3), Some("❯ prod"));
    assert_eq!(shown.committed, ["✓ env: prod", "▸ jig deploy prod --replicas 3"]);
}

#[test]
fn typing_filters_the_list() {
    let demo = demo();
    let deploy = demo.recipe(&["deploy"]).unwrap();
    let (outcome, shown) = prompt(deploy, Invocation::new(["deploy"]), &["env"], "st\r");
    assert_eq!(completed(outcome).args["env"], Value::from("staging"));
    assert_eq!(
        shown.frames[2],
        "? env  Target environment\n› st\n❯ staging\n  1 of 3 · ↑↓ move · enter select · esc cancel"
    );
    // Up from the top wraps to the bottom.
    let (outcome, _) = prompt(deploy, Invocation::new(["deploy"]), &["env"], &format!("{UP}\r"));
    assert_eq!(completed(outcome).args["env"], Value::from("prod"));
}

#[test]
fn every_way_of_backing_out_cancels() {
    let demo = demo();
    let deploy = demo.recipe(&["deploy"]).unwrap();
    for input in [ESC, CTRL_C, CTRL_D, "", &format!("{DOWN}{ESC}"), &format!("st{CTRL_C}")] {
        let (outcome, shown) = prompt(deploy, Invocation::new(["deploy"]), &["env"], input);
        assert_eq!(outcome, PromptOutcome::Cancelled, "input {input:?}");
        assert_eq!(shown.committed, ["✗ cancelled"]);
    }
    // Cancelling a later question discards the earlier answers too.
    let (outcome, shown) = prompt(&publish(), Invocation::new(["publish"]), &ALL, &format!("\r4{ESC}"));
    assert_eq!(outcome, PromptOutcome::Cancelled);
    assert_eq!(shown.committed, ["✓ channel: stable", "✗ cancelled"]);
}

#[test]
fn every_type_in_declaration_order() {
    let input = [
        "\r",   // channel: the first entry
        "40\r", // count: out of range, so it is asked again
        CTRL_U,
        "8\r",
        "y",              // strict
        "notes.md\r",     // file
        "s3cr3t\r",       // key
        "v1\rlatest\r\r", // tags: two values, then an empty line
        " ",              // targets: toggle linux,
        DOWN,
        DOWN,
        " \r",    //   and windows
        "dev\r",  // branch: filter down to `develop`
        "0.25\r", // ratio
    ]
    .concat();
    let (outcome, shown) = prompt(&publish(), Invocation::new(["publish"]).arg("verbose", true), &ALL, &input);
    assert_eq!(
        completed(outcome),
        Invocation::new(["publish"])
            .arg("verbose", true)
            .arg("channel", "stable")
            .arg("count", 8i64)
            .arg("strict", true)
            .arg("file", "notes.md")
            .arg("key", "s3cr3t")
            .arg("tags", Value::List(vec!["v1".into(), "latest".into()]))
            .arg("targets", Value::List(vec!["linux".into(), "windows".into()]))
            .arg("branch", "develop")
            .arg("ratio", 0.25)
    );
    assert_eq!(
        shown.committed,
        [
            "✓ channel: stable",
            "✓ count: 8",
            "✓ strict: true",
            "✓ file: notes.md",
            "✓ key: (hidden)",
            "✓ tags: v1, latest",
            "✓ targets: linux, windows",
            "✓ branch: develop",
            "✓ ratio: 0.25",
            "▸ jig publish stable 8 true --file notes.md --key <SECRET> --tags v1 --tags latest --targets linux --targets windows --branch develop --ratio 0.25 --verbose",
        ]
    );
    // The secret is never drawn, not while typing and not afterwards.
    assert!(!shown.frames.iter().chain(&shown.committed).any(|text| text.contains("s3cr3t")));
    assert!(shown.frames.iter().any(|f| f == "? key  Signing key (hidden)\n› ••••••"));

    let frame = |needle: &str| {
        shown.frames.iter().find(|f| f.contains(needle)).unwrap_or_else(|| panic!("no frame with {needle:?}"))
    };
    // Each kind of question, as first shown or at a telling moment.
    assert_eq!(frame("? count"), "? count  How many mirrors (integer from 1 to 16)\n› ");
    assert_eq!(frame("✗ 40"), "? count  How many mirrors (integer from 1 to 16)\n› 40\n  ✗ 40 is not between 1 and 16");
    assert_eq!(frame("? strict"), "? strict  Fail on warnings [y/n] ");
    assert_eq!(frame("? file"), "? file  Release notes (existing file)\n› ");
    assert_eq!(frame("• latest"), "? tags  Tags to apply (one per line, empty line to finish)\n  • v1\n  • latest\n› ");
    assert_eq!(
        frame("[x] windows"),
        "\
? targets  Platforms to build
  [x] linux
  [ ] macos
❯ [x] windows
  ↑↓ move · space toggle · enter confirm · type to filter · esc cancel"
    );
    assert_eq!(
        frame("› dev"),
        "? branch  Branch to release from\n› dev\n❯ develop\n  1 of 2 · ↑↓ move · enter select · esc cancel"
    );
    assert_eq!(frame("? ratio"), "? ratio (number from 0.0 to 1.0)\n› ");
}

#[test]
fn input_is_validated_with_the_types_own_wording() {
    let publish = publish();
    let (outcome, shown) =
        prompt(&publish, Invocation::new(["publish"]), &["count"], &format!("many\r{CTRL_U}0\r{CTRL_U}\r3\r"));
    assert_eq!(completed(outcome).args["count"], Value::Int(3));
    for error in ["✗ expected an integer, got `many`", "✗ 0 is not between 1 and 16", "✗ a value is required"] {
        assert!(shown.frames.iter().any(|f| f.ends_with(error)), "no frame ends with {error:?}");
    }
    let (outcome, shown) = prompt(&publish, Invocation::new(["publish"]), &["ratio"], &format!("2\r{CTRL_U}0.5\r"));
    assert_eq!(completed(outcome).args["ratio"], Value::Float(0.5));
    assert!(shown.frames.iter().any(|f| f.ends_with("✗ 2.0 is not between 0.0 and 1.0")));
    // The answer under the error stays editable: backspace and retype.
    let (outcome, _) = prompt(&publish, Invocation::new(["publish"]), &["count"], "17\r\x7f6\r");
    assert_eq!(completed(outcome).args["count"], Value::Int(16));
}

#[test]
fn a_required_list_needs_at_least_one_value() {
    let publish = publish();
    let (outcome, shown) = prompt(&publish, Invocation::new(["publish"]), &["tags"], "\rv1\r\r");
    assert_eq!(completed(outcome).args["tags"], Value::List(vec!["v1".into()]));
    assert!(shown.frames.iter().any(|f| f.ends_with("› \n  ✗ enter at least one value")));
    let (outcome, shown) = prompt(&publish, Invocation::new(["publish"]), &["targets"], &format!("\r{DOWN} \r"));
    assert_eq!(completed(outcome).args["targets"], Value::List(vec!["macos".into()]));
    assert!(shown.frames.iter().any(|f| f.ends_with("✗ select at least one with space")));
    // Each item of a typed list is validated too.
    let ports = recipe("open", 1, vec![pos("ports", list(int(Some(1), Some(65535)))).doc("Ports to open")]);
    let (outcome, shown) = prompt(&ports, Invocation::new(["open"]), &["ports"], &format!("80\rhttp\r{CTRL_U}443\r\r"));
    assert_eq!(completed(outcome).args["ports"], Value::List(vec![Value::Int(80), Value::Int(443)]));
    assert!(
        shown.frames.iter().any(|f| f.ends_with("  • 80\n› http\n  ✗ expected an integer, got `http`")),
        "{:#?}",
        shown.frames
    );
    assert_eq!(shown.committed, ["✓ ports: 80, 443", "▸ jig open 80 443"]);
}

#[test]
fn choices_that_cannot_be_listed_are_typed_in() {
    let publish = publish();
    let (outcome, shown) = scripted::prompt_missing(
        &publish,
        Invocation::new(["publish"]),
        &names(&["branch"]),
        RunFlags::default(),
        &no_choices,
        &ctx(80),
        SIZE,
        b"feature/x\r",
    );
    assert_eq!(completed(outcome).args["branch"], Value::from("feature/x"));
    assert_eq!(shown.frames[0], "? branch  Branch to release from\n› ");
    assert_eq!(shown.committed, ["✓ branch: feature/x", "▸ jig publish --branch feature/x"]);
}

#[test]
fn nothing_missing_asks_nothing() {
    let publish = publish();
    let given = Invocation::new(["publish"]).arg("channel", "beta");
    let (outcome, shown) = prompt(&publish, given.clone(), &[], "");
    assert_eq!(completed(outcome), given);
    assert!(shown.frames.is_empty());
    assert_eq!(shown.committed, ["▸ jig publish beta"]);
    // A name that is not a parameter of the recipe is ignored.
    let (outcome, _) = prompt(&publish, given.clone(), &["nope"], "");
    assert_eq!(completed(outcome), given);
}

// --- how it looks ----------------------------------------------------------

#[test]
fn the_run_flags_appear_in_the_command_shown() {
    let demo = demo();
    let deploy = demo.recipe(&["deploy"]).unwrap();
    let flags = RunFlags { dry_run: true, yes: true, ..RunFlags::default() };
    let (_, shown) = scripted::prompt_missing(
        deploy,
        Invocation::new(["deploy"]),
        &names(&["env"]),
        flags,
        &branches,
        &ctx(80),
        SIZE,
        b"\r",
    );
    assert_eq!(shown.committed, ["✓ env: dev", "▸ jig --dry-run --yes deploy dev"]);
}

#[test]
fn colour_and_ascii() {
    let demo = demo();
    let deploy = demo.recipe(&["deploy"]).unwrap();
    let run = |ctx: &Context| {
        scripted::prompt_missing(
            deploy,
            Invocation::new(["deploy"]),
            &names(&["env"]),
            RunFlags::default(),
            &branches,
            ctx,
            SIZE,
            b"\r",
        )
        .1
    };
    let coloured = run(&colored_ctx(80));
    assert_eq!(coloured.committed, ["\x1b[1;32m✓\x1b[0m \x1b[1menv\x1b[0m: dev", "\x1b[2m▸ jig deploy dev\x1b[0m"]);
    let ascii = run(&Context { unicode: false, ..ctx(80) });
    assert_eq!(
        ascii.frames[0],
        "? env  Target environment\n> dev\n  staging\n  prod\n  up/down move - enter select - type to filter - esc cancel"
    );
    assert_eq!(ascii.committed, ["* env: dev", "> jig deploy dev"]);
    let (outcome, ascii) = scripted::prompt_missing(
        deploy,
        Invocation::new(["deploy"]),
        &names(&["env"]),
        RunFlags::default(),
        &branches,
        &Context { unicode: false, ..ctx(80) },
        SIZE,
        ESC.as_bytes(),
    );
    assert_eq!((outcome, ascii.committed), (PromptOutcome::Cancelled, vec!["x cancelled".to_string()]));
}

#[test]
fn frames_never_exceed_the_terminal() {
    let input = ["\r", "8\r", "y", "notes.md\r", "k\r", "a\r\r", " \r", "\r", "0.5\r"].concat();
    for size in [(80, 24), (40, 10), (24, 6)] {
        let (outcome, shown) = scripted::prompt_missing(
            &publish(),
            Invocation::new(["publish"]),
            &names(&ALL),
            RunFlags::default(),
            &branches,
            &ctx(80),
            size,
            input.as_bytes(),
        );
        assert!(matches!(outcome, PromptOutcome::Completed(_)), "{size:?}");
        for text in &shown.frames {
            assert!(text.lines().count() < size.1, "{size:?}: frame taller than the terminal:\n{text}");
            assert_tidy_width(text, size.0 - 1);
        }
    }
}

fn assert_tidy_width(text: &str, width: usize) {
    for line in text.lines() {
        let columns = unicode_width::UnicodeWidthStr::width(line);
        assert!(columns <= width, "line is {columns} columns, wider than {width}: {line:?}");
    }
}

// --- the command line shown afterwards --------------------------------------

#[test]
fn equivalent_commands() {
    let demo = demo();
    let ctx = ctx(80);
    let show = |path: &[&str], invocation: Invocation| {
        equivalent_command(demo.recipe(path).unwrap(), &invocation, RunFlags::default(), &ctx)
    };
    assert_eq!(show(&["check"], Invocation::new(["check"])), "jig check");
    assert_eq!(
        show(&["db", "migrate"], Invocation::new(["db", "migrate"]).arg("env", "prod").arg("target", "0042")),
        "jig db migrate 0042 --env prod"
    );
    // Flags: on, off, and off through the negation where there is one.
    assert_eq!(show(&["build"], Invocation::new(["build"]).arg("release", true)), "jig build --release");
    assert_eq!(show(&["build"], Invocation::new(["build"]).arg("release", false)), "jig build --release=false");
    assert_eq!(show(&["test"], Invocation::new(["test"]).arg("color", false)), "jig test --no-color");
    assert_eq!(show(&["test"], Invocation::new(["test"]).arg("color", true)), "jig test --color");
    // Quoting only where a shell needs it.
    assert_eq!(show(&["greet"], Invocation::new(["greet"]).arg("name", "big world")), "jig greet 'big world'");
    assert_eq!(show(&["greet"], Invocation::new(["greet"]).arg("name", "it's")), "jig greet 'it'\\''s'");
    assert_eq!(show(&["greet"], Invocation::new(["greet"]).arg("name", "")), "jig greet ''");
    // Lists: repeated options, spread positionals.
    let tags = Value::List(vec!["a".into(), "b c".into()]);
    assert_eq!(
        show(&["deploy"], Invocation::new(["deploy"]).arg("env", "dev").arg("tag", tags)),
        "jig deploy dev --tag a --tag 'b c'"
    );
    let files = Value::List(vec!["src".into(), "my lib".into()]);
    assert_eq!(show(&["fmt"], Invocation::new(["fmt"]).arg("files", files)), "jig fmt src 'my lib'");
    // Values that look like options are made unambiguous.
    assert_eq!(
        show(&["docker", "build"], Invocation::new(["docker", "build"]).arg("tag", "-rc1")),
        "jig docker build --tag=-rc1"
    );
    assert_eq!(
        show(&["greet"], Invocation::new(["greet"]).arg("name", "-x").arg("shout", true)),
        "jig greet --shout -- -x"
    );
    // Secrets are never shown, whatever they are.
    assert_eq!(
        show(&["deploy"], Invocation::new(["deploy"]).arg("env", "prod").arg("token", "hunter2")),
        "jig deploy prod --token <SECRET>"
    );
    let flags = RunFlags { dry_run: true, trace: true, quiet: true, yes: true };
    assert_eq!(
        equivalent_command(demo.recipe(&["check"]).unwrap(), &Invocation::new(["check"]), flags, &ctx),
        "jig --dry-run --trace --quiet --yes check"
    );
}

// --- the picker ------------------------------------------------------------

fn choose(schema: &Schema, size: (usize, usize), input: &str) -> (Option<Vec<String>>, Transcript) {
    scripted::choose_recipe(schema, &ctx(80), size, input.as_bytes())
}

#[test]
fn the_picker_lists_every_public_recipe() {
    let (picked, shown) = choose(&demo(), SIZE, "\r");
    assert_eq!(picked, Some(names(&["build"])));
    snapshot("picker_80", &format!("{}\n", shown.frames[0]));
    assert!(!shown.frames[0].contains("_setup"));
    // The list is erased afterwards; what runs next says what was chosen.
    assert!(shown.committed.is_empty());
}

#[test]
fn the_picker_filters_fuzzily() {
    let demo = demo();
    assert_eq!(choose(&demo, SIZE, "dbm\r").0, Some(names(&["db", "migrate"])));
    assert_eq!(choose(&demo, SIZE, "mig\r").0, Some(names(&["db", "migrate"])));
    assert_eq!(choose(&demo, SIZE, "db sh\r").0, Some(names(&["db", "shell"])));
    assert_eq!(choose(&demo, SIZE, "push\r").0, Some(names(&["docker", "push"])));
    // Summaries match too, below any name that does.
    assert_eq!(choose(&demo, SIZE, "release\r").0, Some(names(&["deploy"])));
    let (_, shown) = choose(&demo, SIZE, "bu");
    snapshot("picker_filtered_80", &format!("{}\n", shown.frames[2]));
    // Nothing matches: Enter does nothing, clearing the filter brings the list back.
    let (picked, shown) = choose(&demo, SIZE, &format!("zzz\r{CTRL_U}\r"));
    assert_eq!(picked, Some(names(&["build"])));
    assert!(shown.frames[3].contains("no matches"), "{}", shown.frames[3]);
}

#[test]
fn the_picker_moves_with_arrows_and_ctrl_n_p() {
    let demo = demo();
    assert_eq!(choose(&demo, SIZE, &format!("{DOWN}{DOWN}\r")).0, Some(names(&["deploy"])));
    assert_eq!(choose(&demo, SIZE, "\x0e\x0e\x10\r").0, Some(names(&["test"])));
    assert_eq!(choose(&demo, SIZE, &format!("{UP}\r")).0, Some(names(&["docker", "push"])));
    assert_eq!(choose(&demo, SIZE, "\x1b[F\x1b[A\r").0, Some(names(&["docker", "build"])), "End, then Up");
    assert_eq!(choose(&demo, SIZE, "\x1b[6~\r").0, Some(names(&["docker", "push"])), "Page Down stops at the end");
}

#[test]
fn the_picker_cancels_and_leaves_no_trace() {
    for input in [ESC, CTRL_C, CTRL_D, "", &format!("dep{ESC}")] {
        let (picked, shown) = choose(&demo(), SIZE, input);
        assert_eq!(picked, None, "input {input:?}");
        assert!(shown.committed.is_empty());
    }
}

#[test]
fn the_picker_fits_short_and_narrow_terminals() {
    let demo = demo();
    let (picked, shown) = choose(&demo, (80, 8), &format!("{}\r", DOWN.repeat(9)));
    assert_eq!(picked, Some(names(&["db", "seed"])));
    for frame in &shown.frames {
        assert!(frame.lines().count() <= 7, "taller than the terminal:\n{frame}");
    }
    assert_eq!(
        shown.frames[9],
        "\
? Choose a recipe
› 
  check                Everything needed before a release
  db migrate [TARGET]  Apply pending migrations
  db rollback          Roll back the most recent migrations
❯ db seed <FILES>...   Load seed data
  13 of 13 · ↑↓ move · enter select · esc cancel"
    );
    let (_, shown) = choose(&demo, (30, 24), "");
    assert_tidy_width(&shown.frames[0], 29);
    assert!(shown.frames[0].contains("\n  deploy <ENV>         Deploy\n"), "{}", shown.frames[0]);
    // A resize in the middle is just another redraw.
    let (picked, shown) = choose(&demo, SIZE, &format!("{DOWN}\r"));
    assert_eq!((picked, shown.frames.len()), (Some(names(&["test"])), 2));
}

#[test]
fn choose_is_a_command_and_reenters_the_normal_flow() {
    assert_eq!(parse("jig --choose").unwrap(), Action::Choose { flags: RunFlags::default() });
    assert_eq!(
        parse("jig -n --choose").unwrap(),
        Action::Choose { flags: RunFlags { dry_run: true, ..RunFlags::default() } }
    );
    assert!(failed(parse("jig --choose build")).rendered().contains("unexpected argument `build` after `--choose`"));
    assert!(failed(parse("jig --choose --list")).rendered().contains("cannot be used with"));
    assert_eq!(failed(parse_with(None, "jig --choose", &ctx(80))).kind(), &CliErrorKind::NoJigfile);

    // Pick `deploy`, which needs an argument, and answer the question.
    let demo = demo();
    let ctx = ctx(80);
    let flags = RunFlags { trace: true, ..RunFlags::default() };
    let (picked, _) = choose(&demo, SIZE, "depl\r");
    let path = picked.unwrap();
    let err = failed(parse_recipe(&demo, &path, flags, &ctx));
    let CliErrorKind::MissingArguments { recipe, invocation, missing, flags } = err.kind().clone() else {
        panic!("{err}")
    };
    let (outcome, shown) = scripted::prompt_missing(
        demo.recipe(&recipe).unwrap(),
        invocation,
        &missing,
        flags,
        &branches,
        &ctx,
        SIZE,
        b"prod\r",
    );
    assert_eq!(completed(outcome), Invocation::new(["deploy"]).arg("env", "prod"));
    assert_eq!(shown.committed, ["✓ env: prod", "▸ jig --trace deploy prod"]);

    // A recipe that needs nothing runs straight away; a stale path is an error.
    assert_eq!(
        parse_recipe(&demo, &names(&["db", "shell"]), flags, &ctx).unwrap(),
        Action::Run { invocation: Invocation::new(["db", "shell"]), flags }
    );
    assert_eq!(
        parse_recipe(&demo, &names(&["b"]), flags, &ctx).unwrap(),
        Action::Run { invocation: Invocation::new(["build"]), flags }
    );
    assert!(matches!(
        failed(parse_recipe(&demo, &names(&["db", "nope"]), flags, &ctx)).kind(),
        CliErrorKind::UnknownRecipe { .. }
    ));
    assert!(matches!(failed(parse_recipe(&demo, &[], flags, &ctx)).kind(), CliErrorKind::UnknownRecipe { .. }));
}

#[test]
fn nothing_interactive_happens_without_a_terminal() {
    // Under `cargo test` stdin is not a terminal (and CI may be set), so the
    // real entry points must decline without drawing or blocking.
    let demo = demo();
    let deploy = demo.recipe(&["deploy"]).unwrap();
    if !jig_cli::is_interactive() {
        let outcome =
            jig_cli::prompt_missing(deploy, Invocation::new(["deploy"]), &names(&["env"]), &branches, &ctx(80));
        assert_eq!(outcome, PromptOutcome::NotInteractive);
    }
}
