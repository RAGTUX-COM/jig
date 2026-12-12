use super::have;
use crate::exec::{Script, StdioMode, run_script, try_run_script};
use jig_model::{CancelToken, StepStatus, Stream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn sh() -> Vec<String> {
    vec!["sh".into(), "-eu".into(), "-c".into()]
}

struct Run {
    status: StepStatus,
    /// Every output event, with the time since the script started.
    events: Vec<(Duration, Stream, String)>,
}

impl Run {
    fn stream(&self, stream: Stream) -> String {
        self.events.iter().filter(|(_, s, _)| *s == stream).map(|(_, _, data)| data.as_str()).collect()
    }

    fn stdout(&self) -> String {
        self.stream(Stream::Stdout)
    }

    fn stderr(&self) -> String {
        self.stream(Stream::Stderr)
    }
}

fn run_with(
    text: &str,
    shell: &[String],
    cwd: &Path,
    env: &[(String, String)],
    stdio: StdioMode,
    cancel: &CancelToken,
) -> Run {
    let started = Instant::now();
    let mut events = Vec::new();
    let status = run_script(
        &Script { text, shell, cwd, env, as_file: text.starts_with("#!") },
        stdio,
        cancel,
        &mut |stream, data| {
            events.push((started.elapsed(), stream, data));
        },
    );
    Run { status, events }
}

/// Run a `sh` script with captured output in a fresh directory.
fn capture(text: &str) -> Run {
    let dir = tempfile::tempdir().unwrap();
    run_with(text, &sh(), dir.path(), &[], StdioMode::Capture, &CancelToken::new())
}

fn cancel_after(delay: Duration) -> CancelToken {
    let cancel = CancelToken::new();
    let handle = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(delay);
        handle.cancel();
    });
    cancel
}

#[cfg(unix)]
fn process_exists(pid: i32) -> bool {
    // SAFETY: signal 0 only checks for existence.
    unsafe { libc::kill(pid, 0) == 0 }
}

#[cfg(unix)]
fn wait_until_gone(pid: i32) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if !process_exists(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

// ---- status ---------------------------------------------------------------

#[test]
fn exit_codes() {
    if super::skip_without_sh() {
        return;
    }
    assert_eq!(capture("true").status, StepStatus::Success);
    assert_eq!(capture("exit 0").status, StepStatus::Success);
    assert_eq!(capture("exit 3").status, StepStatus::Failed { code: 3 });
    assert_eq!(capture("exit 255").status, StepStatus::Failed { code: 255 });
    assert_eq!(capture("false").status, StepStatus::Failed { code: 1 });
    // `-e` from the shell setting stops at the first failing command.
    let run = capture("echo before\nfalse\necho after");
    assert_eq!(run.status, StepStatus::Failed { code: 1 });
    assert_eq!(run.stdout(), "before\n");
}

#[cfg(unix)]
#[test]
fn signals() {
    if super::skip_without_sh() {
        return;
    }
    assert_eq!(capture("kill -TERM $$").status, StepStatus::Signaled { signal: libc::SIGTERM });
    assert_eq!(capture("kill -KILL $$").status, StepStatus::Signaled { signal: libc::SIGKILL });
    assert_eq!(capture("kill -INT $$").status, StepStatus::Signaled { signal: libc::SIGINT });
    assert_eq!(StepStatus::Signaled { signal: libc::SIGKILL }.exit_code(), 137);
}

#[test]
fn spawn_failures_are_errors() {
    if super::skip_without_sh() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancelToken::new();
    let run = run_with("true", &["jig-test-no-such-shell".into()], dir.path(), &[], StdioMode::Capture, &cancel);
    match run.status {
        StepStatus::Error { message } => {
            assert!(message.starts_with("could not run `jig-test-no-such-shell`: "), "{message}")
        }
        other => panic!("{other:?}"),
    }
    let run = run_with("true", &[], dir.path(), &[], StdioMode::Capture, &cancel);
    assert_eq!(run.status, StepStatus::Error { message: "the `shell` setting is an empty list".into() });

    let missing = dir.path().join("gone");
    let run = run_with("true", &sh(), &missing, &[], StdioMode::Capture, &cancel);
    assert_eq!(
        run.status,
        StepStatus::Error { message: format!("working directory `{}` does not exist", missing.display()) }
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_script_too_large_for_one_argument_says_what_to_do() {
    if super::skip_without_sh() {
        return;
    }
    // Linux passes at most 128 KiB in a single argument.
    let padding = format!("# {}\n", "x".repeat(200 * 1024));
    let run = capture(&format!("echo small\n{padding}"));
    assert_eq!(
        run.status,
        StepStatus::Error {
            message: "the script is too large to pass to `sh` as one argument (200 KiB); start the recipe \
                      with a `#!` line, such as `#!/bin/sh`, so that it runs from a file"
                .into()
        }
    );
    // Which is true: from a file the same script runs.
    let run = capture(&format!("#!/bin/sh\necho small\n{padding}"));
    assert_eq!(run.status, StepStatus::Success);
    assert_eq!(run.stdout(), "small\n");
    // Just under the limit there is nothing to report.
    let run = capture(&format!("echo small\n# {}\n", "x".repeat(120 * 1024)));
    assert_eq!(run.status, StepStatus::Success);

    // The same refusal for another reason (here many parameters that are
    // too much together) is not blamed on the script.
    let dir = tempfile::tempdir().unwrap();
    let env: Vec<_> = (0..80).map(|i| (format!("big_{i}"), "x".repeat(100 * 1024))).collect();
    let run = run_with("echo small", &sh(), dir.path(), &env, StdioMode::Capture, &CancelToken::new());
    match run.status {
        StepStatus::Error { message } => {
            assert!(message.starts_with("could not run `sh`: "), "{message}");
            assert!(message.ends_with("together are more than the system can pass to a program"), "{message}");
        }
        other => panic!("{other:?}"),
    }
}

/// One value larger than the system passes in one string: the failure
/// says which entry of the environment it is, for the caller to name.
#[test]
#[cfg(target_os = "linux")]
fn a_value_too_large_for_one_environment_string_is_pointed_out() {
    if super::skip_without_sh() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let start = |env: &[(String, String)], text: &str| {
        let script = Script { text, shell: &sh(), cwd: dir.path(), env, as_file: text.starts_with("#!") };
        try_run_script(&script, StdioMode::Capture, &CancelToken::new(), &mut |_, _| {})
    };
    let small = ("small".to_string(), "x".to_string());
    let big = |name: &str, kib: usize| (name.to_string(), "x".repeat(kib * 1024));
    for text in ["echo small", "#!/bin/sh\necho small\n"] {
        let failure = start(&[small.clone(), big("big", 200), small.clone()], text).err().unwrap();
        assert_eq!(failure.oversized, Some(1));
        assert_eq!(
            failure.message,
            "too large to pass to a script: it is 200 KiB, and the system takes at most 128 KiB in one value"
        );
    }
    // The largest is the one named.
    let failure = start(&[big("a", 130), big("b", 300), big("c", 129)], "echo small").err().unwrap();
    assert_eq!(failure.oversized, Some(1));
    // Of two entries with one name only the later is passed.
    let failure = start(&[big("a", 300), big("b", 130), ("a".to_string(), "x".to_string())], "echo small");
    assert_eq!(failure.err().unwrap().oversized, Some(1));
    assert_eq!(
        start(&[big("a", 300), ("a".to_string(), "x".to_string())], "echo small").ok(),
        Some(StepStatus::Success)
    );
    // Just under the limit there is nothing to report: the string is
    // `name=value` and its terminator.
    let fits = ("v".to_string(), "x".repeat(128 * 1024 - 3));
    assert_eq!(start(&[fits], "echo small").ok(), Some(StepStatus::Success));
    let too_long = ("v".to_string(), "x".repeat(128 * 1024 - 2));
    assert_eq!(start(&[too_long], "echo small").err().unwrap().oversized, Some(0));
}

/// Started again by the test below, with stale variables in its
/// environment: it plays the part of a jig that a recipe of another jig
/// has started.
#[test]
#[ignore = "helper process for the test below; does nothing when run directly"]
fn stale_values_helper() {
    if std::env::var_os("JIG_TEST_STALE_VALUES").is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let env = vec![("__jig_fresh".to_string(), "new".to_string())];
    let script = "env | grep '^__jig_' | sort | tr '\\n' ' '";
    let run = run_with(script, &sh(), dir.path(), &env, StdioMode::Capture, &CancelToken::new());
    println!("the script saw: [{}]", run.stdout());
    let file =
        run_with(&format!("#!/bin/sh\n{script}"), &sh(), dir.path(), &env, StdioMode::Capture, &CancelToken::new());
    println!("the file saw: [{}]", file.stdout());
}

/// The variables that carry values to a script are the script's own: the
/// ones jig itself was started with are not passed on.
#[test]
fn values_that_jig_inherited_are_not_passed_on() {
    if super::skip_without_sh() {
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tests::exec::stale_values_helper", "--ignored", "--nocapture", "--test-threads=1"])
        .env("JIG_TEST_STALE_VALUES", "1")
        .env("__jig_stale", "old")
        .env("__jig_fresh", "old")
        .env("__jig_1", "old")
        .env("__jigsaw", "kept")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("the script saw: [__jig_fresh=new ]"), "{stdout}");
    assert!(stdout.contains("the file saw: [__jig_fresh=new ]"), "{stdout}");
}

// ---- the whole body is one script -----------------------------------------

#[test]
fn the_body_runs_as_one_script() {
    if super::skip_without_sh() {
        return;
    }
    let run = capture("x=1\nif [ \"$x\" = 1 ]; then\n  cd /\n  y=two\nfi\necho \"$x $y $(pwd)\"\n");
    assert_eq!(run.status, StepStatus::Success);
    assert_eq!(run.stdout(), "1 two /\n");
}

#[test]
fn the_shell_setting_is_used() {
    if super::skip_without_sh() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let shell: Vec<String> = vec!["sh".into(), "-c".into(), "echo \"shell saw: $0\"".into()];
    let run = run_with("the script", &shell, dir.path(), &[], StdioMode::Capture, &CancelToken::new());
    assert_eq!(run.stdout(), "shell saw: the script\n");
}

// ---- environment and working directory ------------------------------------

#[test]
fn environment_is_exported() {
    if super::skip_without_sh() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let env: Vec<(String, String)> = vec![
        ("dry_run".into(), "true".into()),
        ("replicas".into(), "4".into()),
        ("tags".into(), "a b\nc".into()),
        ("message".into(), "it's \"quoted\" $HOME".into()),
        ("empty".into(), String::new()),
        ("APP_NAME".into(), "demo".into()),
    ];
    let script = "printf '%s|' \"$dry_run\" \"$replicas\" \"$tags\" \"$message\" \"${empty-unset}\" \"$APP_NAME\"";
    let run = run_with(script, &sh(), dir.path(), &env, StdioMode::Capture, &CancelToken::new());
    assert_eq!(run.status, StepStatus::Success);
    assert_eq!(run.stdout(), "true|4|a b\nc|it's \"quoted\" $HOME||demo|");
}

#[test]
fn the_parent_environment_is_inherited() {
    if super::skip_without_sh() {
        return;
    }
    let run = capture("printf '%s' \"$PATH\"");
    assert_eq!(run.stdout(), std::env::var("PATH").unwrap());
}

#[test]
fn working_directory() {
    if super::skip_without_sh() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().canonicalize().unwrap();
    let run = run_with("pwd; touch made-here", &sh(), &cwd, &[], StdioMode::Capture, &CancelToken::new());
    assert_eq!(run.stdout(), format!("{}\n", cwd.display()));
    assert!(cwd.join("made-here").exists());
}

// ---- stdio ----------------------------------------------------------------

#[test]
fn capture_separates_stdout_and_stderr() {
    if super::skip_without_sh() {
        return;
    }
    let run = capture("echo out; echo err >&2; echo out2");
    assert_eq!(run.stdout(), "out\nout2\n");
    assert_eq!(run.stderr(), "err\n");
}

#[test]
fn capture_gives_the_script_an_empty_stdin() {
    if super::skip_without_sh() {
        return;
    }
    let run = capture("if read line; then echo \"read: $line\"; else echo eof; fi");
    assert_eq!(run.status, StepStatus::Success);
    assert_eq!(run.stdout(), "eof\n");
}

#[test]
fn captured_output_is_forwarded_promptly() {
    if super::skip_without_sh() {
        return;
    }
    let started = Instant::now();
    let run = capture("echo first; sleep 2; echo second; echo late >&2");
    let total = started.elapsed();
    assert_eq!(run.status, StepStatus::Success);
    assert_eq!(run.stdout(), "first\nsecond\n");
    assert_eq!(run.stderr(), "late\n");
    let (first_at, _, first) = &run.events[0];
    assert_eq!(first, "first\n");
    assert!(*first_at < Duration::from_millis(1500), "first output arrived after {first_at:?}");
    let (second_at, ..) = run.events.iter().find(|(_, _, data)| data.contains("second")).unwrap();
    assert!(*second_at >= Duration::from_millis(1900), "second output arrived after {second_at:?}");
    assert!(total >= Duration::from_secs(2));
}

#[test]
fn large_output_is_not_lost() {
    if super::skip_without_sh() {
        return;
    }
    let run = capture("i=0; while [ $i -lt 20000 ]; do echo \"line $i\"; i=$((i+1)); done; echo done >&2");
    assert_eq!(run.status, StepStatus::Success);
    let stdout = run.stdout();
    assert_eq!(stdout.lines().count(), 20000);
    assert!(stdout.starts_with("line 0\n"));
    assert!(stdout.ends_with("line 19999\n"));
    assert_eq!(run.stderr(), "done\n");
}

#[test]
fn utf8_characters_are_not_split_across_events() {
    if super::skip_without_sh() {
        return;
    }
    // "é" is C3 A9 and "🎉" is F0 9F 8E 89; the pauses force separate reads.
    let run = capture("printf 'caf\\303'; sleep 0.3; printf '\\251 \\360\\237'; sleep 0.3; printf '\\216\\211!\\n'");
    assert_eq!(run.status, StepStatus::Success);
    assert_eq!(run.stdout(), "café 🎉!\n");
    assert!(run.events.len() >= 3, "expected separate events, got {:?}", run.events);
    for (_, _, data) in &run.events {
        assert!(!data.contains('\u{FFFD}'), "{data:?}");
    }
    assert_eq!(run.events[0].2, "caf");
}

#[test]
fn invalid_utf8_is_decoded_lossily() {
    if super::skip_without_sh() {
        return;
    }
    let run = capture("printf 'a\\377b\\n'");
    assert_eq!(run.stdout(), "a\u{FFFD}b\n");
    // A sequence cut off by the end of the output.
    let run = capture("printf 'end\\303'");
    assert_eq!(run.stdout(), "end\u{FFFD}");
    // An incomplete sequence followed by ordinary text.
    let run = capture("printf 'x\\360\\237'; sleep 0.2; printf 'y'");
    assert_eq!(run.stdout(), "x\u{FFFD}y");
}

#[test]
fn inherit_emits_no_output_events() {
    if super::skip_without_sh() {
        return;
    }
    let _serial = super::serial_inherit();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out.txt");
    // Output goes to a file so the test's own stdout stays clean.
    let script = format!("echo inherited > '{}'; exit 4", out.display());
    let run = run_with(&script, &sh(), dir.path(), &[], StdioMode::Inherit, &CancelToken::new());
    assert_eq!(run.status, StepStatus::Failed { code: 4 });
    assert!(run.events.is_empty());
    assert_eq!(std::fs::read_to_string(out).unwrap(), "inherited\n");
}

#[cfg(unix)]
#[test]
fn process_groups() {
    if super::skip_without_sh() {
        return;
    }
    let _serial = super::serial_inherit();
    let own_group = unsafe { libc::getpgrp() };
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("pgid.txt");
    // `ps` may be missing in minimal environments; /proc is Linux-only.
    let script = format!(
        "ps -o pgid= -p $$ > '{}' 2>/dev/null || cut -d' ' -f5 /proc/$$/stat > '{}'",
        out.display(),
        out.display()
    );
    let read = || std::fs::read_to_string(&out).unwrap().trim().parse::<i32>();

    let run = run_with(&script, &sh(), dir.path(), &[], StdioMode::Inherit, &CancelToken::new());
    assert_eq!(run.status, StepStatus::Success);
    let Ok(inherit_group) = read() else {
        eprintln!("cannot determine process groups here; skipping");
        return;
    };
    assert_eq!(inherit_group, own_group, "an inherit-mode script stays in jig's process group");

    let run = run_with(&script, &sh(), dir.path(), &[], StdioMode::Capture, &CancelToken::new());
    assert_eq!(run.status, StepStatus::Success);
    assert_ne!(read().unwrap(), own_group, "a capture-mode script gets its own process group");
}

#[test]
fn a_lingering_background_process_does_not_block_completion() {
    if super::skip_without_sh() {
        return;
    }
    let started = Instant::now();
    let run = capture("sleep 20 &\necho started");
    assert_eq!(run.status, StepStatus::Success);
    assert_eq!(run.stdout(), "started\n");
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
}

// ---- #! scripts -----------------------------------------------------------

#[cfg(unix)]
#[test]
fn shebang_script_runs_with_its_interpreter() {
    if super::skip_without_sh() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let env = vec![("name".to_string(), "wörld".to_string())];
    // The shell setting is ignored for a `#!` script: a bogus one proves it.
    let shell = vec!["jig-test-no-such-shell".to_string()];
    let script = "#!/bin/sh\necho \"hello $name from $(pwd)\"\nexit 7\n";
    let cwd = dir.path().canonicalize().unwrap();
    let run = run_with(script, &shell, &cwd, &env, StdioMode::Capture, &CancelToken::new());
    assert_eq!(run.status, StepStatus::Failed { code: 7 });
    assert_eq!(run.stdout(), format!("hello wörld from {}\n", cwd.display()));
}

#[cfg(unix)]
#[test]
fn shebang_script_in_python() {
    if super::skip_without_sh() {
        return;
    }
    if !have("python3") || !Path::new("/usr/bin/env").exists() {
        eprintln!("python3 not available; skipping");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let env = vec![("name".to_string(), "world".to_string()), ("shout".to_string(), "true".to_string())];
    let script = "#!/usr/bin/env python3\nimport os\nmsg = f\"hello {os.environ['name']}\"\nprint(msg.upper() if os.environ[\"shout\"] == \"true\" else msg)";
    let run = run_with(script, &sh(), dir.path(), &env, StdioMode::Capture, &CancelToken::new());
    assert_eq!(run.status, StepStatus::Success, "{}", run.stderr());
    assert_eq!(run.stdout(), "HELLO WORLD\n");
}

#[cfg(unix)]
#[test]
fn shebang_with_a_missing_interpreter_is_an_error() {
    if super::skip_without_sh() {
        return;
    }
    let run = capture("#!/jig-test/no/such/interpreter\necho hi\n");
    match run.status {
        StepStatus::Error { message } => {
            assert!(message.starts_with("could not run `"), "{message}");
            assert!(message.ends_with("(is the interpreter named on the `#!` line installed?)"), "{message}");
        }
        other => panic!("{other:?}"),
    }
}

/// A `#!/bin/sh` script that prints its own path, so the test can check the
/// file is gone afterwards.
#[cfg(unix)]
fn temp_script_path(run: &Run) -> PathBuf {
    let stdout = run.stdout();
    let path = PathBuf::from(stdout.lines().next().expect("the script printed its path"));
    assert!(path.is_absolute(), "{path:?}");
    assert!(path.file_name().unwrap().to_str().unwrap().starts_with("jig-"), "{path:?}");
    path
}

#[cfg(unix)]
#[test]
fn temp_script_is_removed_after_success() {
    if super::skip_without_sh() {
        return;
    }
    let run = capture("#!/bin/sh\necho \"$0\"\ntest -x \"$0\" && echo executable\n");
    assert_eq!(run.status, StepStatus::Success);
    assert!(run.stdout().ends_with("executable\n"));
    assert!(!temp_script_path(&run).exists());
}

#[cfg(unix)]
#[test]
fn temp_script_is_removed_after_failure() {
    if super::skip_without_sh() {
        return;
    }
    let run = capture("#!/bin/sh\necho \"$0\"\nexit 9\n");
    assert_eq!(run.status, StepStatus::Failed { code: 9 });
    assert!(!temp_script_path(&run).exists());

    let run = capture("#!/bin/sh\necho \"$0\"\nkill -KILL $$\n");
    assert_eq!(run.status, StepStatus::Signaled { signal: libc::SIGKILL });
    assert!(!temp_script_path(&run).exists());
}

#[cfg(unix)]
#[test]
fn temp_script_is_removed_after_cancel() {
    if super::skip_without_sh() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let cancel = cancel_after(Duration::from_millis(300));
    let run = run_with("#!/bin/sh\necho \"$0\"\nsleep 30\n", &sh(), dir.path(), &[], StdioMode::Capture, &cancel);
    assert_eq!(run.status, StepStatus::Cancelled);
    assert!(!temp_script_path(&run).exists());
}

#[cfg(unix)]
#[test]
fn temp_script_is_removed_when_it_cannot_start() {
    if super::skip_without_sh() {
        return;
    }
    use std::collections::BTreeSet;
    let leftovers = || -> BTreeSet<PathBuf> {
        let prefix = format!("jig-{}-", std::process::id());
        crate::exec::script_dirs()
            .iter()
            .flat_map(|dir| std::fs::read_dir(dir).unwrap())
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(&prefix)))
            .collect()
    };
    let run = capture("#!/jig-test/no/such/interpreter\n");
    assert!(matches!(run.status, StepStatus::Error { .. }));
    // Other tests create and remove their own scripts concurrently, so look
    // for files that stay around rather than for an empty set.
    let before = leftovers();
    std::thread::sleep(Duration::from_millis(300));
    let stale: Vec<_> = before.intersection(&leftovers()).cloned().collect();
    let stuck: Vec<_> = stale
        .iter()
        .filter(|p| std::fs::read_to_string(p).is_ok_and(|text| text.contains("no/such/interpreter")))
        .collect();
    assert!(stuck.is_empty(), "{stuck:?}");
}

// ---- cancellation ---------------------------------------------------------

#[cfg(unix)]
#[test]
fn cancel_kills_the_whole_process_tree_quickly() {
    if super::skip_without_sh() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let cancel = cancel_after(Duration::from_millis(400));
    let started = Instant::now();
    // A background child and a foreground grandchild, both long-running.
    let script = "sleep 30 &\necho \"bg $!\"\nsh -c 'echo \"fg $$\"; sleep 30; echo unreachable'\necho unreachable\n";
    let run = run_with(script, &sh(), dir.path(), &[], StdioMode::Capture, &cancel);
    let elapsed = started.elapsed();
    assert_eq!(run.status, StepStatus::Cancelled);
    assert!(elapsed < Duration::from_millis(1900), "cancel took {elapsed:?}");
    let stdout = run.stdout();
    assert!(!stdout.contains("unreachable"), "{stdout}");
    let pids: Vec<i32> = stdout.lines().filter_map(|line| line.split(' ').nth(1)?.parse().ok()).collect();
    assert_eq!(pids.len(), 2, "{stdout}");
    for pid in pids {
        assert!(wait_until_gone(pid), "process {pid} survived the cancel");
    }
}

#[cfg(unix)]
#[test]
fn cancel_escalates_to_sigkill() {
    if super::skip_without_sh() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let cancel = cancel_after(Duration::from_millis(300));
    let started = Instant::now();
    // The script ignores SIGTERM, and so does everything it starts.
    let script = "trap '' TERM\necho \"pid $$\"\nwhile true; do sleep 1; done\n";
    let run = run_with(script, &sh(), dir.path(), &[], StdioMode::Capture, &cancel);
    let elapsed = started.elapsed();
    assert_eq!(run.status, StepStatus::Cancelled);
    assert!(elapsed >= Duration::from_millis(2200), "killed too early: {elapsed:?}");
    assert!(elapsed < Duration::from_millis(4500), "killed too late: {elapsed:?}");
    let pid: i32 = run.stdout().trim().strip_prefix("pid ").unwrap().parse().unwrap();
    assert!(wait_until_gone(pid));
}

#[cfg(unix)]
#[test]
fn cancel_in_inherit_mode_signals_the_child() {
    if super::skip_without_sh() {
        return;
    }
    if super::skip_as_group_leader() {
        return;
    }
    let _serial = super::serial_inherit();
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let cancel = cancel_after(Duration::from_millis(300));
    let started = Instant::now();
    // `exec` makes the shell become `sleep`, so the child is the sleeper.
    let script = format!("echo $$ > '{}'\nexec sleep 30\n", pid_file.display());
    let run = run_with(&script, &sh(), dir.path(), &[], StdioMode::Inherit, &cancel);
    assert_eq!(run.status, StepStatus::Cancelled);
    assert!(started.elapsed() < Duration::from_millis(1900), "{:?}", started.elapsed());
    let pid: i32 = std::fs::read_to_string(pid_file).unwrap().trim().parse().unwrap();
    assert!(wait_until_gone(pid));
}

#[test]
fn an_already_cancelled_run_starts_nothing() {
    if super::skip_without_sh() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancelToken::new();
    cancel.cancel();
    let run = run_with("touch ran", &sh(), dir.path(), &[], StdioMode::Capture, &cancel);
    assert_eq!(run.status, StepStatus::Cancelled);
    assert!(!dir.path().join("ran").exists());
}

#[test]
fn a_finished_script_is_not_reported_as_cancelled() {
    if super::skip_without_sh() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancelToken::new();
    let run = run_with("exit 2", &sh(), dir.path(), &[], StdioMode::Capture, &cancel);
    cancel.cancel();
    assert_eq!(run.status, StepStatus::Failed { code: 2 });
}

// ---- decoder --------------------------------------------------------------

#[test]
fn many_scripts_can_run_concurrently() {
    if super::skip_without_sh() {
        return;
    }
    let handles: Vec<_> = (0..16)
        .map(|i| {
            std::thread::spawn(move || {
                let text = if i % 2 == 0 { format!("#!/bin/sh\necho {i}\n") } else { format!("echo {i}") };
                let run = capture(&text);
                assert_eq!(run.status, StepStatus::Success, "{:?}", run.status);
                assert_eq!(run.stdout(), format!("{i}\n"));
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
}

// ---- where `#!` scripts are written ---------------------------------------

#[cfg(unix)]
#[test]
fn private_script_directory() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let base = tempfile::tempdir().unwrap();
    let base = base.path().canonicalize().unwrap();
    // Created on first use, for the user alone.
    let dir = crate::exec::private_dir(&base).expect("the directory can be created");
    assert_eq!(dir, base.join("jig"));
    assert_eq!(std::fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
    // Used again as it is.
    assert_eq!(crate::exec::private_dir(&base), Some(dir.clone()));
    // Opened up by someone, it is closed again.
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
    assert_eq!(crate::exec::private_dir(&base), Some(dir.clone()));
    assert_eq!(std::fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);

    // Not a directory of the user's own making: a link to somewhere else...
    let elsewhere = tempfile::tempdir().unwrap();
    let linked = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), linked.path().join("jig")).unwrap();
    assert_eq!(crate::exec::private_dir(linked.path()), None);
    // ...a file...
    let blocked = tempfile::tempdir().unwrap();
    std::fs::write(blocked.path().join("jig"), "").unwrap();
    assert_eq!(crate::exec::private_dir(blocked.path()), None);
    // ...a base that does not exist, or is not absolute.
    assert_eq!(crate::exec::private_dir(&base.join("missing")), None);
    assert_eq!(crate::exec::private_dir(Path::new("relative/dir")), None);
    // Someone else's directory (the system's own, here) is not trusted.
    if std::fs::metadata("/").is_ok_and(|root| root.uid() != unsafe { libc::geteuid() }) && Path::new("/jig").is_dir() {
        assert_eq!(crate::exec::private_dir(Path::new("/")), None);
    }
}

#[cfg(unix)]
#[test]
fn scripts_run_from_the_private_directory_when_there_is_one() {
    if super::skip_without_sh() {
        return;
    }
    let dirs = crate::exec::script_dirs();
    assert_eq!(dirs.last(), Some(&std::env::temp_dir()), "the system's directory is the fallback");
    let run = capture("#!/bin/sh\necho \"$0\"\n");
    assert_eq!(run.status, StepStatus::Success);
    let script = temp_script_path(&run);
    assert!(dirs.iter().any(|dir| script.parent() == Some(dir)), "{script:?} is in none of {dirs:?}");
    if dirs.len() == 2 && std::env::var_os("XDG_RUNTIME_DIR").is_some() {
        // Unless that directory does not allow running files, it is used.
        let private = &dirs[0];
        assert!(private.ends_with("jig"));
        assert!(script.parent() == Some(private) || script.parent() == Some(&dirs[1]));
    }
}

#[cfg(unix)]
#[test]
fn stale_scripts_are_removed() {
    let dir = tempfile::tempdir().unwrap();
    // A process that has certainly ended: its id is free again.
    let mut child = std::process::Command::new("true").spawn().expect("`true` runs");
    let dead = child.id();
    child.wait().unwrap();
    let own = std::process::id();
    let stale = dir.path().join(format!("jig-{dead}-0-0000abcd"));
    let also_stale = dir.path().join(format!("jig-{dead}-17-deadbeef"));
    let ours = dir.path().join(format!("jig-{own}-0-0000abcd"));
    let live = dir.path().join("jig-1-0-0000abcd");
    let unrelated = [dir.path().join("jig-notes.txt"), dir.path().join("jig-"), dir.path().join("other")];
    let directory = dir.path().join(format!("jig-{dead}-dir"));
    for file in [&stale, &also_stale, &ours, &live].into_iter().chain(&unrelated) {
        std::fs::write(file, "#!/bin/sh\n").unwrap();
    }
    std::fs::create_dir(&directory).unwrap();

    crate::exec::remove_stale_scripts(dir.path());

    assert!(!stale.exists() && !also_stale.exists(), "scripts of a process that is gone are removed");
    assert!(ours.exists(), "this process's own scripts stay");
    assert!(live.exists(), "scripts of a process that exists stay (process 1 always does)");
    assert!(unrelated.iter().all(|file| file.exists()), "files that are not jig's scripts stay");
    assert!(directory.exists(), "only files are removed");
    // A directory that cannot be read is nothing to worry about.
    crate::exec::remove_stale_scripts(&dir.path().join("missing"));
}
