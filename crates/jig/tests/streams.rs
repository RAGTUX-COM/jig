//! Stream discipline and colour (DESIGN.md 2).

#[macro_use]
mod common;

use common::{Jig, Project, demo_dir, has_ansi};

#[test]
fn recipe_stdout_is_byte_exact() {
    let p = Project::new(
        "r:\n    printf 'no newline'\nbin:\n    printf '\\000\\001\\377\\r\\n\\033[0m end'\nnl:\n    printf '\\n\\n\\n'\n",
    );
    let out = p.jig().arg("r").run();
    out.ok();
    assert_eq!(out.stdout_bytes, b"no newline");
    let out = p.jig().arg("bin").run();
    out.ok();
    assert_eq!(out.stdout_bytes, b"\x00\x01\xff\r\n\x1b[0m end");
    let out = p.jig().arg("nl").run();
    assert_eq!(out.stdout_bytes, b"\n\n\n");
}

#[test]
fn chrome_goes_to_stderr() {
    let p = Project::new("a:\n    echo a-out\nb: a\n    echo b-out\n");
    let out = p.jig().arg("b").run();
    out.ok().stdout_is("a-out\nb-out\n").stderr_has("a").stderr_has("b");
    out.stderr_lacks("a-out");
}

#[test]
fn script_stderr_goes_to_stderr() {
    let p = Project::new("r:\n    echo to-err >&2\n    echo to-out\n");
    p.jig().arg("r").run().ok().stdout_is("to-out\n").stderr_has("to-err\n");
}

#[test]
fn errors_go_to_stderr() {
    let p = Project::new("r:\n    exit 3\n");
    p.jig().arg("r").run().code(3).stdout_empty().stderr_has("error");
    p.jig().arg("nope").run().code(2).stdout_empty().stderr_has("error");
}

#[test]
fn help_list_dump_show_go_to_stdout() {
    let demo = || Jig::at(&demo_dir());
    for args in [
        vec!["--help"],
        vec!["-h"],
        vec!["--list"],
        vec!["--dump"],
        vec!["--show", "deploy"],
        vec!["deploy", "--help"],
        vec!["db"],
        vec!["--version"],
    ] {
        let out = demo().args(&args).run();
        out.ok().stderr_empty();
        assert!(!out.stdout_bytes.is_empty(), "{args:?} printed nothing");
    }
}

#[test]
fn megabytes_of_output() {
    let p = Project::new(
        "r:\n    i=0\n    while [ $i -lt 40000 ]; do echo \"line $i 0123456789012345678901234567890123456789\"; i=$((i+1)); done\n",
    );
    let out = p.jig().args(["-q", "r"]).run();
    out.ok();
    let text = out.stdout();
    assert_eq!(text.lines().count(), 40000);
    assert!(text.len() > 1_900_000, "{}", text.len());
    assert!(text.ends_with("line 39999 0123456789012345678901234567890123456789\n"));
}

#[test]
fn large_binary_output_is_untouched() {
    require!("head", "od");
    let p = Project::new("r:\n    head -c 3000000 /dev/zero\n");
    let out = p.jig().args(["-q", "r"]).run();
    out.ok();
    assert_eq!(out.stdout_bytes.len(), 3_000_000);
    assert!(out.stdout_bytes.iter().all(|b| *b == 0));
}

#[test]
fn not_a_tty_means_no_colour_by_default() {
    let p = Project::new("r:\n    echo out\n");
    let out = p.jig().colorful().arg("r").run();
    assert!(!has_ansi(&out.stderr()), "{:?}", out.stderr());
    let out = Jig::at(&demo_dir()).colorful().arg("--help").run();
    assert!(!has_ansi(&out.stdout()));
    let out = Jig::at(&demo_dir()).colorful().args(["deploy", "prd"]).run();
    assert!(!has_ansi(&out.stderr()));
}

#[test]
fn color_always_colours_help_errors_and_progress() {
    let demo = || Jig::at(&demo_dir()).colorful();
    assert!(has_ansi(&demo().args(["--color", "always", "--help"]).run().stdout()));
    assert!(has_ansi(&demo().args(["--color=always", "--list"]).run().stdout()));
    assert!(has_ansi(&demo().args(["--color", "always", "deploy", "prd"]).run().stderr()));
    let p = Project::new("r:\n    echo plain\n");
    let out = p.jig().colorful().args(["--color", "always", "r"]).run();
    out.ok().stdout_is("plain\n");
    assert!(has_ansi(&out.stderr()));
}

#[test]
fn color_never_wins_over_clicolor_force() {
    let out = Jig::at(&demo_dir()).colorful().env("CLICOLOR_FORCE", "1").args(["--color", "never", "--help"]).run();
    assert!(!has_ansi(&out.stdout()));
}

#[test]
fn clicolor_force_colours_a_pipe() {
    let out = Jig::at(&demo_dir()).colorful().env("CLICOLOR_FORCE", "1").arg("--help").run();
    assert!(has_ansi(&out.stdout()));
}

#[test]
fn no_color_disables_auto_colour() {
    let out = Jig::at(&demo_dir()).env("NO_COLOR", "1").env("CLICOLOR_FORCE", "1").arg("--help").run();
    assert!(!has_ansi(&out.stdout()));
}

#[test]
fn color_always_overrides_no_color() {
    let out = Jig::at(&demo_dir()).env("NO_COLOR", "1").args(["--color", "always", "--help"]).run();
    assert!(has_ansi(&out.stdout()));
}

#[test]
fn colour_uses_only_16_colour_sgr_codes() {
    let out = Jig::at(&demo_dir()).colorful().args(["--color", "always", "deploy", "--help"]).run();
    let text = out.stdout();
    for seq in text.split('\u{1b}').skip(1) {
        let body = seq.strip_prefix('[').expect("CSI");
        let end = body.find('m').expect("SGR");
        for code in body[..end].split(';').filter(|c| !c.is_empty()) {
            let n: u32 = code.parse().unwrap();
            assert!(matches!(n, 0..=9 | 22..=29 | 30..=37 | 39 | 40..=47 | 49 | 90..=97 | 100..=107), "code {n}");
        }
    }
}

#[test]
fn invalid_color_value_is_a_usage_error() {
    Jig::at(&demo_dir()).args(["--color", "sometimes", "--list"]).run().code(2).stderr_has("sometimes");
}

#[test]
fn recipe_output_is_never_coloured_or_altered_by_jig() {
    let p = Project::new("r:\n    printf 'x'\n");
    let out = p.jig().colorful().args(["--color", "always", "r"]).run();
    assert_eq!(out.stdout_bytes, b"x");
}

#[test]
fn width_follows_columns() {
    let narrow = Jig::at(&demo_dir()).env("COLUMNS", "60").args(["deploy", "--help"]).run();
    let wide = Jig::at(&demo_dir()).env("COLUMNS", "120").args(["deploy", "--help"]).run();
    narrow.ok();
    wide.ok();
    for line in narrow.stdout().lines() {
        assert!(line.chars().count() <= 60, "too wide at 60: {line:?}");
    }
    for line in wide.stdout().lines() {
        assert!(line.chars().count() <= 120, "too wide at 120: {line:?}");
    }
    assert!(narrow.stdout().lines().count() >= wide.stdout().lines().count());
}

#[test]
fn width_80_fits_every_help_screen() {
    let demo = || Jig::at(&demo_dir());
    for args in [
        vec!["--help"],
        vec!["-h"],
        vec!["--list"],
        vec!["deploy", "--help"],
        vec!["test", "--help"],
        vec!["db", "--help"],
        vec!["db", "migrate", "--help"],
    ] {
        let out = demo().args(&args).run();
        out.ok();
        for line in out.stdout().lines() {
            assert!(line.chars().count() <= 80, "{args:?}: {line:?}");
        }
    }
}

#[test]
fn very_narrow_terminal_does_not_panic() {
    for cols in ["1", "10", "20", "0", "abc", "100000"] {
        let out = Jig::at(&demo_dir()).env("COLUMNS", cols).args(["deploy", "--help"]).run();
        out.ok().stderr_lacks("panicked");
    }
}
