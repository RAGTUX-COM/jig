use super::*;
use crate::eval::{EvalError, Scope, eval};
use jig_model::SourceMap;

fn run_in(fixture: &Fixture, locals: &[Local], e: &Expr) -> Result<Value, EvalError> {
    let module = fixture.module();
    eval(e, &Scope { module: &module, locals })
}

/// Evaluate with nothing in scope.
fn ok(e: Expr) -> Value {
    run_in(&Fixture::new(), &[], &e).unwrap()
}

fn err(e: Expr) -> EvalError {
    run_in(&Fixture::new(), &[], &e).unwrap_err()
}

fn text(e: Expr) -> String {
    match ok(e) {
        Value::Str(s) => s,
        other => panic!("expected a string, got {other:?}"),
    }
}

// ---- literals and strings -------------------------------------------------

#[test]
fn literals() {
    assert_eq!(ok(s("hello")), Value::from("hello"));
    assert_eq!(ok(int(-7)), Value::Int(-7));
    assert_eq!(ok(float(1.5)), Value::Float(1.5));
    assert_eq!(ok(boolean(true)), Value::Bool(true));
    assert_eq!(ok(list(vec![s("a"), int(2)])), Value::List(vec![Value::from("a"), Value::Int(2)]));
    assert_eq!(ok(list(vec![])), Value::List(vec![]));
    assert_eq!(ok(paren(int(3))), Value::Int(3));
}

#[test]
fn string_interpolation_is_plain_text() {
    let fixture = Fixture::new();
    let locals =
        [local("who", "wide world"), local("n", 3_i64), local("on", true), local("tags", strings(&["a b", "c"]))];
    let e = string(vec![
        lit("hi "),
        interp(var("who")),
        lit(" x"),
        interp(var("n")),
        lit(" "),
        interp(var("on")),
        lit(" ["),
        interp(var("tags")),
        lit("]"),
    ]);
    // No shell quoting inside a string literal; lists are joined by spaces.
    assert_eq!(run_in(&fixture, &locals, &e).unwrap(), Value::from("hi wide world x3 true [a b c]"));
}

// ---- operators ------------------------------------------------------------

#[test]
fn plus_adds_numbers() {
    assert_eq!(ok(add(int(2), int(3))), Value::Int(5));
    assert_eq!(ok(add(int(2), float(0.5))), Value::Float(2.5));
    assert_eq!(ok(add(float(0.5), int(2))), Value::Float(2.5));
    assert_eq!(ok(add(float(0.25), float(0.5))), Value::Float(0.75));
    assert_eq!(ok(add(int(-7), int(7))), Value::Int(0));
    let e = err(at(add(int(i64::MAX), int(1)), 4, 9));
    assert_eq!(e.message, "integer overflow in `+`");
    assert_eq!(e.span, Some(Span::new(FileId(0), 4, 9)));
}

#[test]
fn plus_concatenates_lists() {
    assert_eq!(ok(add(list(vec![s("a")]), list(vec![s("b"), s("c")]))), strings(&["a", "b", "c"]));
    assert_eq!(ok(add(list(vec![]), list(vec![]))), strings(&[]));
}

#[test]
fn plus_otherwise_concatenates_text() {
    assert_eq!(text(add(s("v"), int(2))), "v2");
    assert_eq!(text(add(int(2), s("v"))), "2v");
    assert_eq!(text(add(s("a"), s("b"))), "ab");
    assert_eq!(text(add(s("is "), boolean(true))), "is true");
    assert_eq!(text(add(s("x="), float(1.5))), "x=1.5");
    assert_eq!(text(add(list(vec![s("a"), s("b")]), s("!"))), "a b!");
    assert_eq!(text(add(add(s("a"), s("b")), s("c"))), "abc");
}

#[test]
fn slash_joins_paths_with_one_separator() {
    let join = |a: Expr, b: Expr| text(bin(BinaryOp::Join, a, b));
    assert_eq!(join(s("out"), s("bin")), "out/bin");
    assert_eq!(join(s("out/"), s("bin")), "out/bin");
    assert_eq!(join(s("out"), s("/bin")), "out/bin");
    assert_eq!(join(s("out//"), s("//bin")), "out/bin");
    assert_eq!(join(s("/"), s("bin")), "/bin");
    assert_eq!(join(s(""), s("bin")), "bin");
    assert_eq!(join(s("out"), s("")), "out");
    assert_eq!(join(s("v"), int(2)), "v/2");
    assert_eq!(text(bin(BinaryOp::Join, bin(BinaryOp::Join, s("a"), s("b")), s("c"))), "a/b/c");
    let e = err(bin(BinaryOp::Join, s("a"), at(list(vec![s("b")]), 7, 12)));
    assert_eq!(e.message, "`/` needs a path, got a list");
    assert_eq!(e.span, Some(Span::new(FileId(0), 7, 12)));
}

#[test]
fn equality() {
    let eq = |a: Expr, b: Expr| ok(bin(BinaryOp::Eq, a, b));
    let ne = |a: Expr, b: Expr| ok(bin(BinaryOp::Ne, a, b));
    assert_eq!(eq(s("a"), s("a")), Value::Bool(true));
    assert_eq!(eq(s("a"), s("b")), Value::Bool(false));
    assert_eq!(ne(s("a"), s("b")), Value::Bool(true));
    assert_eq!(ne(s("a"), s("a")), Value::Bool(false));
    assert_eq!(eq(int(1), int(1)), Value::Bool(true));
    assert_eq!(eq(int(1), float(1.0)), Value::Bool(true));
    assert_eq!(eq(float(1.5), int(1)), Value::Bool(false));
    assert_eq!(eq(boolean(true), boolean(true)), Value::Bool(true));
    assert_eq!(eq(list(vec![s("a"), int(1)]), list(vec![s("a"), float(1.0)])), Value::Bool(true));
    assert_eq!(eq(list(vec![s("a")]), list(vec![s("a"), s("b")])), Value::Bool(false));
    // Values of different types are simply unequal.
    assert_eq!(eq(s("1"), int(1)), Value::Bool(false));
    assert_eq!(ne(s("true"), boolean(true)), Value::Bool(true));
}

#[test]
fn logic_needs_booleans_and_short_circuits() {
    let and = |a: Expr, b: Expr| bin(BinaryOp::And, a, b);
    let or = |a: Expr, b: Expr| bin(BinaryOp::Or, a, b);
    assert_eq!(ok(and(boolean(true), boolean(true))), Value::Bool(true));
    assert_eq!(ok(and(boolean(true), boolean(false))), Value::Bool(false));
    assert_eq!(ok(or(boolean(false), boolean(true))), Value::Bool(true));
    assert_eq!(ok(or(boolean(false), boolean(false))), Value::Bool(false));
    // The right-hand side is not evaluated when the left decides.
    let boom = || call("error", vec![s("evaluated")]);
    assert_eq!(ok(and(boolean(false), boom())), Value::Bool(false));
    assert_eq!(ok(or(boolean(true), boom())), Value::Bool(true));
    assert_eq!(err(and(boolean(true), boom())).message, "evaluated");

    let e = err(and(at(s("yes"), 1, 6), boolean(true)));
    assert_eq!(e.message, "`&&` needs a boolean, got a string");
    assert_eq!(e.span, Some(Span::new(FileId(0), 1, 6)));
    assert_eq!(err(or(boolean(false), int(1))).message, "`||` needs a boolean, got an integer");
}

#[test]
fn not() {
    assert_eq!(ok(super::not(boolean(true))), Value::Bool(false));
    assert_eq!(ok(super::not(super::not(boolean(true)))), Value::Bool(true));
    assert_eq!(err(super::not(list(vec![]))).message, "`!` needs a boolean, got a list");
}

#[test]
fn if_else() {
    assert_eq!(text(if_(boolean(true), s("yes"), s("no"))), "yes");
    assert_eq!(text(if_(boolean(false), s("yes"), s("no"))), "no");
    // `else if` nests in the else branch; only the chosen branch is evaluated.
    let chain = |n: i64| {
        if_(bin(BinaryOp::Eq, int(n), int(1)), s("one"), if_(bin(BinaryOp::Eq, int(n), int(2)), s("two"), s("many")))
    };
    assert_eq!(text(chain(1)), "one");
    assert_eq!(text(chain(2)), "two");
    assert_eq!(text(chain(3)), "many");
    assert_eq!(text(if_(boolean(true), s("fine"), call("error", vec![s("not taken")]))), "fine");
    assert_eq!(err(if_(float(1.0), s("a"), s("b"))).message, "an `if` condition needs a boolean, got a number");
}

// ---- built-in functions ---------------------------------------------------

#[test]
fn env_reads_the_environment() {
    let path = std::env::var("PATH").expect("PATH is set in the test environment");
    assert_eq!(text(call("env", vec![s("PATH")])), path);
    assert_eq!(text(call("env", vec![s("PATH"), s("fallback")])), path);
    assert_eq!(text(call("env", vec![s("JIG_TEST_SURELY_UNSET"), s("fallback")])), "fallback");
    // A non-string fallback keeps its type.
    assert_eq!(ok(call("env", vec![s("JIG_TEST_SURELY_UNSET"), int(4)])), Value::Int(4));

    let e = err(at(call("env", vec![s("JIG_TEST_SURELY_UNSET")]), 2, 30));
    assert_eq!(e.message, "environment variable `JIG_TEST_SURELY_UNSET` is not set");
    assert_eq!(e.span, Some(Span::new(FileId(0), 2, 30)));
    assert!(e.help.unwrap().contains("env(\"JIG_TEST_SURELY_UNSET\", \"...\")"));
}

#[test]
fn env_fallback_is_lazy() {
    let boom = call("error", vec![s("PATH must be set")]);
    assert!(matches!(ok(call("env", vec![s("PATH"), boom.clone()])), Value::Str(_)));
    assert_eq!(err(call("env", vec![s("JIG_TEST_SURELY_UNSET"), boom])).message, "PATH must be set");
}

#[test]
fn env_falls_back_to_dotenv() {
    let mut fixture = Fixture::new();
    let path = fixture.root().join(".env");
    std::fs::write(&path, "JIG_TEST_FROM_DOTENV=from-file\nPATH=ignored\n").unwrap();
    fixture.dotenv = Some(DotenvSpec { path, required: false });
    let get = |name: &str| run_in(&fixture, &[], &call("env", vec![s(name)]));
    assert_eq!(get("JIG_TEST_FROM_DOTENV").unwrap(), Value::from("from-file"));
    // The real environment wins over the file.
    assert_eq!(get("PATH").unwrap(), Value::from(std::env::var("PATH").unwrap()));
    assert!(get("JIG_TEST_SURELY_UNSET").is_err());
}

#[test]
fn dotenv_problems_are_reported() {
    let mut fixture = Fixture::new();
    let path = fixture.root().join("missing.env");
    fixture.dotenv = Some(DotenvSpec { path: path.clone(), required: true });
    let e = run_in(&fixture, &[], &call("env", vec![s("JIG_TEST_SURELY_UNSET"), s("x")])).unwrap_err();
    assert_eq!(e.message, format!("dotenv file `{}` does not exist", path.display()));

    // Not required: a missing file is the same as an empty one.
    fixture.dotenv = Some(DotenvSpec { path: path.clone(), required: false });
    assert_eq!(
        run_in(&fixture, &[], &call("env", vec![s("JIG_TEST_SURELY_UNSET"), s("x")])).unwrap(),
        Value::from("x")
    );

    std::fs::write(&path, "this is not valid\n").unwrap();
    let e = run_in(&fixture, &[], &call("env", vec![s("JIG_TEST_SURELY_UNSET"), s("x")])).unwrap_err();
    assert_eq!(e.message, format!("{}: line 1: expected `NAME=value`", path.display()));
}

#[test]
fn platform_functions() {
    assert_eq!(text(call("os", vec![])), std::env::consts::OS);
    assert_eq!(text(call("arch", vec![])), std::env::consts::ARCH);
    #[cfg(target_os = "linux")]
    assert_eq!(text(call("os", vec![])), "linux");
    match ok(call("num_cpus", vec![])) {
        Value::Int(n) => assert!(n >= 1),
        other => panic!("{other:?}"),
    }
}

#[test]
fn location_functions() {
    let fixture = Fixture::new();
    let root = fixture.root();
    let get = |name: &str| run_in(&fixture, &[], &call(name, vec![])).unwrap();
    assert_eq!(get("jigfile"), Value::from(root.join("jigfile").to_str().unwrap()));
    assert_eq!(get("jigfile_dir"), Value::from(root.to_str().unwrap()));
    assert_eq!(get("module_dir"), Value::from(root.to_str().unwrap()));
    assert_eq!(get("invocation_dir"), Value::from(root.join("invoked-from").to_str().unwrap()));
}

#[test]
fn path_helpers() {
    let one = |name: &str, arg: &str| text(call(name, vec![s(arg)]));
    assert_eq!(text(call("join", vec![s("a"), s("b")])), "a/b");
    assert_eq!(text(call("join", vec![s("a/"), s("/b/"), s("c.txt")])), "a/b/c.txt");
    assert_eq!(text(call("join", vec![s("/"), s("etc"), s("hosts")])), "/etc/hosts");

    assert_eq!(one("parent_dir", "a/b/c.txt"), "a/b");
    assert_eq!(one("parent_dir", "a/b/"), "a");
    assert_eq!(one("parent_dir", "/etc/hosts"), "/etc");
    assert_eq!(one("parent_dir", "/etc"), "/");
    assert_eq!(one("parent_dir", "/"), "/");
    assert_eq!(one("parent_dir", "file.txt"), ".");

    assert_eq!(one("file_name", "a/b/c.tar.gz"), "c.tar.gz");
    assert_eq!(one("file_name", "a/b/"), "b");
    assert_eq!(one("file_name", "/"), "");
    assert_eq!(one("file_stem", "a/b/c.tar.gz"), "c.tar");
    assert_eq!(one("file_stem", ".bashrc"), ".bashrc");
    assert_eq!(one("extension", "a/b/c.tar.gz"), "gz");
    assert_eq!(one("extension", "Makefile"), "");
}

#[test]
fn absolute_path_and_path_exists_are_relative_to_the_module() {
    let fixture = Fixture::new();
    let root = fixture.root();
    std::fs::create_dir(root.join("sub")).unwrap();
    std::fs::write(root.join("sub/file.txt"), "x").unwrap();
    let one = |name: &str, arg: &str| run_in(&fixture, &[], &call(name, vec![s(arg)])).unwrap();
    assert_eq!(one("absolute_path", "sub/file.txt"), Value::from(root.join("sub/file.txt").to_str().unwrap()));
    assert_eq!(
        one("absolute_path", "./sub/../sub/./file.txt"),
        Value::from(root.join("sub/file.txt").to_str().unwrap())
    );
    assert_eq!(one("absolute_path", "."), Value::from(root.to_str().unwrap()));
    assert_eq!(one("absolute_path", "/etc/../tmp"), Value::from("/tmp"));
    assert_eq!(one("path_exists", "sub/file.txt"), Value::Bool(true));
    assert_eq!(one("path_exists", "sub"), Value::Bool(true));
    assert_eq!(one("path_exists", "sub/nope.txt"), Value::Bool(false));
    assert_eq!(one("path_exists", root.join("sub").to_str().unwrap()), Value::Bool(true));
}

#[test]
fn string_helpers() {
    let one = |name: &str, arg: &str| text(call(name, vec![s(arg)]));
    assert_eq!(one("trim", "  padded \n"), "padded");
    assert_eq!(one("uppercase", "héllo"), "HÉLLO");
    assert_eq!(one("lowercase", "HÉLLO"), "héllo");
    assert_eq!(text(call("replace", vec![s("a-b-c"), s("-"), s("_")])), "a_b_c");
    assert_eq!(text(call("replace", vec![s("abc"), s("x"), s("y")])), "abc");
    assert_eq!(
        err(call("replace", vec![s("abc"), s(""), s("y")])).message,
        "`replace` needs a non-empty text to search for"
    );
    // Scalars are accepted in their text form; lists are not.
    assert_eq!(text(call("uppercase", vec![boolean(true)])), "TRUE");
    assert_eq!(text(call("trim", vec![int(5)])), "5");
    assert_eq!(err(call("trim", vec![list(vec![])])).message, "`trim` needs a string, got a list");
}

#[test]
fn quote_always_quotes() {
    assert_eq!(text(call("quote", vec![s("safe")])), "'safe'");
    assert_eq!(text(call("quote", vec![s("it's here")])), r"'it'\''s here'");
    assert_eq!(text(call("quote", vec![s("")])), "''");
    assert_eq!(text(call("quote", vec![int(3)])), "'3'");
    assert_eq!(text(call("quote", vec![list(vec![s("a"), s("b c")])])), "'a' 'b c'");
}

#[test]
fn list_helpers() {
    assert_eq!(ok(call("lines", vec![s("a\nb\r\n\nc\n")])), strings(&["a", "b", "", "c"]));
    assert_eq!(ok(call("lines", vec![s("")])), strings(&[]));
    assert_eq!(ok(call("split", vec![s("a,b,,c"), s(",")])), strings(&["a", "b", "", "c"]));
    assert_eq!(ok(call("split", vec![s("a::b"), s("::")])), strings(&["a", "b"]));
    assert_eq!(ok(call("split", vec![s(""), s(",")])), strings(&[]));
    assert_eq!(err(call("split", vec![s("abc"), s("")])).message, "`split` needs a non-empty separator");

    assert_eq!(text(call("join_list", vec![list(vec![s("a"), int(2), boolean(true)]), s(", ")])), "a, 2, true");
    assert_eq!(text(call("join_list", vec![list(vec![]), s(",")])), "");
    assert_eq!(err(call("join_list", vec![s("abc"), s(",")])).message, "`join_list` needs a list, got a string");

    assert_eq!(ok(call("len", vec![list(vec![s("a"), s("b")])])), Value::Int(2));
    assert_eq!(ok(call("len", vec![s("héllo")])), Value::Int(5));
    assert_eq!(ok(call("len", vec![s("")])), Value::Int(0));
    assert_eq!(err(call("len", vec![int(5)])).message, "`len` needs a string or a list, got an integer");
}

#[test]
fn error_aborts_with_the_message() {
    let e = err(at(call("error", vec![add(s("unsupported: "), call("os", vec![]))]), 3, 20));
    assert_eq!(e.message, format!("unsupported: {}", std::env::consts::OS));
    assert_eq!(e.span, Some(Span::new(FileId(0), 3, 20)));
    assert!(!e.not_const);
}

#[test]
fn unknown_function_and_arity() {
    let e = err(call("uppercas", vec![s("x")]));
    assert_eq!(e.message, "unknown function `uppercas`");
    assert_eq!(e.help.as_deref(), Some("did you mean `uppercase`?"));
    assert_eq!(err(call("frobnicate", vec![])).help, None);

    assert_eq!(err(call("trim", vec![])).message, "`trim` takes 1 argument, but 0 were given");
    assert_eq!(err(call("os", vec![s("x")])).message, "`os` takes 0 arguments, but 1 was given");
    assert_eq!(err(call("env", vec![])).message, "`env` takes 1 to 2 arguments, but 0 were given");
    assert_eq!(
        err(call("env", vec![s("a"), s("b"), s("c")])).message,
        "`env` takes 1 to 2 arguments, but 3 were given"
    );
    assert_eq!(err(call("join", vec![s("a")])).message, "`join` takes at least 2 arguments, but 1 was given");
    assert_eq!(err(call("replace", vec![s("a"), s("b")])).message, "`replace` takes 3 arguments, but 2 were given");
}

/// Every function in the DESIGN.md table is implemented.
#[test]
fn every_builtin_is_callable() {
    for function in crate::eval::BUILTINS {
        let args: Vec<Expr> = match function.name {
            "join_list" => vec![list(vec![s("a")]), s(",")],
            "len" => vec![s("abc")],
            "env" => vec![s("PATH")],
            _ => (0..function.min).map(|_| s("x")).collect(),
        };
        let result = run_in(&Fixture::new(), &[], &call(function.name, args));
        match function.name {
            "error" => assert_eq!(result.unwrap_err().message, "x"),
            name => assert!(result.is_ok(), "{name}: {result:?}"),
        }
    }
    assert_eq!(crate::eval::BUILTINS.len(), 25);
}

// ---- backticks ------------------------------------------------------------

#[test]
fn backtick_captures_stdout() {
    if super::skip_without_sh() {
        return;
    }
    assert_eq!(text(tick("echo hello")), "hello");
    assert_eq!(text(tick("printf 'no newline'")), "no newline");
    // Exactly one trailing newline is removed.
    assert_eq!(text(tick("printf 'two\\n\\n'")), "two\n");
    assert_eq!(text(tick("printf 'crlf\\r\\n'")), "crlf");
    assert_eq!(text(tick("printf 'a\\nb\\n'")), "a\nb");
    assert_eq!(text(tick("true")), "");
    // stderr is not part of the value.
    assert_eq!(text(tick("echo out; echo err >&2")), "out");
}

#[test]
fn backtick_runs_in_the_module_directory_with_the_module_shell() {
    if super::skip_without_sh() {
        return;
    }
    let mut fixture = Fixture::new();
    assert_eq!(run_in(&fixture, &[], &tick("pwd")).unwrap(), Value::from(fixture.root().to_str().unwrap()));
    // The shell setting decides what runs: here the "shell" is `echo`.
    fixture.shell = vec!["echo".into(), "ran:".into()];
    assert_eq!(run_in(&fixture, &[], &tick("some text")).unwrap(), Value::from("ran: some text"));
}

#[test]
fn backtick_interpolation_is_passed_in_variables() {
    if super::skip_without_sh() {
        return;
    }
    let fixture = Fixture::new();
    let locals = [local("name", "it's; rm -rf $HOME *"), local("items", strings(&["a b", "c"])), local("n", 3_i64)];
    let e = tick_parts(vec![
        lit("printf '%s|' "),
        interp(var("name")),
        lit(" "),
        interp(var("items")),
        lit(" "),
        interp(var("n")),
        lit(" \"in "),
        interp(var("name")),
        lit(" quotes\" 'and '"),
        interp(add(var("n"), int(1))),
    ]);
    assert_eq!(
        run_in(&fixture, &locals, &e).unwrap(),
        Value::from("it's; rm -rf $HOME *|a b|c|3|in it's; rm -rf $HOME * quotes|and 4|")
    );
    // The command is given the variables it refers to, and no others.
    let seen = tick_parts(vec![
        lit(": "),
        interp(var("name")),
        lit(" "),
        interp(var("items")),
        lit("; env | grep '^__jig_' | sort"),
    ]);
    assert_eq!(
        run_in(&fixture, &locals, &seen).unwrap(),
        Value::from("__jig_items_1=a b\n__jig_items_2=c\n__jig_name=it's; rm -rf $HOME *")
    );
}

#[test]
fn backtick_failure_includes_stderr() {
    if super::skip_without_sh() {
        return;
    }
    let e = err(at(tick("echo partial; echo 'went wrong' >&2; exit 3"), 10, 40));
    assert_eq!(e.message, "backtick command failed with exit code 3: went wrong");
    assert_eq!(e.span, Some(Span::new(FileId(0), 10, 40)));
    assert_eq!(err(tick("exit 1")).message, "backtick command failed with exit code 1");
    assert_eq!(err(tick("kill -KILL $$")).message, "backtick command was killed by signal 9");

    let mut fixture = Fixture::new();
    fixture.shell = vec!["jig-test-no-such-shell".into(), "-c".into()];
    let message = run_in(&fixture, &[], &tick("true")).unwrap_err().message;
    assert!(message.starts_with("backtick could not run `jig-test-no-such-shell`: "), "{message}");
}

#[cfg(target_os = "linux")]
#[test]
fn backtick_too_large_for_one_argument() {
    if super::skip_without_sh() {
        return;
    }
    let e = err(tick(&format!("echo {}", "x".repeat(200 * 1024))));
    assert_eq!(e.message, "backtick command is too large to pass to `sh` as one argument (200 KiB)");
}

#[test]
fn backtick_sees_dotenv_values() {
    if super::skip_without_sh() {
        return;
    }
    let mut fixture = Fixture::new();
    let path = fixture.root().join(".env");
    std::fs::write(&path, "JIG_TEST_DOTENV_TICK='dot value'\n").unwrap();
    fixture.dotenv = Some(DotenvSpec { path, required: false });
    assert_eq!(run_in(&fixture, &[], &tick("echo \"$JIG_TEST_DOTENV_TICK\"")).unwrap(), Value::from("dot value"));
}

#[test]
fn backtick_stops_when_cancelled() {
    if super::skip_without_sh() {
        return;
    }
    let fixture = Fixture::new();
    let cancel = fixture.globals.runtime.as_ref().unwrap().cancel.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(200));
        cancel.cancel();
    });
    let started = std::time::Instant::now();
    let e = run_in(&fixture, &[], &tick("sleep 30")).unwrap_err();
    canceller.join().unwrap();
    assert_eq!(e.message, "backtick cancelled");
    assert!(started.elapsed() < std::time::Duration::from_secs(5), "{:?}", started.elapsed());
}

// ---- variables ------------------------------------------------------------

#[test]
fn variables_resolve_and_parameters_shadow_them() {
    let fixture = Fixture::new()
        .with_variables(vec![variable("version", s("1.4.2")), variable("image", add(s("demo:"), var("version")))]);
    assert_eq!(run_in(&fixture, &[], &var("image")).unwrap(), Value::from("demo:1.4.2"));
    // A parameter hides the module variable of the same name...
    let locals = [local("version", "param")];
    assert_eq!(run_in(&fixture, &locals, &var("version")).unwrap(), Value::from("param"));
    // ...but not inside other variables' definitions.
    assert_eq!(run_in(&fixture, &locals, &var("image")).unwrap(), Value::from("demo:1.4.2"));
    // The latest binding of a name wins.
    let locals = [local("x", "first"), local("x", "second")];
    assert_eq!(run_in(&fixture, &locals, &var("x")).unwrap(), Value::from("second"));
}

#[test]
fn variables_are_lazy() {
    let fixture = Fixture::new()
        .with_variables(vec![variable("broken", call("error", vec![s("never needed")])), variable("fine", s("ok"))]);
    assert_eq!(run_in(&fixture, &[], &var("fine")).unwrap(), Value::from("ok"));
    assert_eq!(run_in(&fixture, &[], &var("broken")).unwrap_err().message, "never needed");
}

#[test]
fn variables_are_evaluated_once_per_run() {
    if super::skip_without_sh() {
        return;
    }
    let fixture = Fixture::new().with_variables(vec![
        variable("stamp", tick("echo x >> count.txt; wc -l < count.txt")),
        variable("twice", add(var("stamp"), var("stamp"))),
    ]);
    let module = fixture.module();
    let scope = Scope { module: &module, locals: &[] };
    let first = eval(&var("stamp"), &scope).unwrap();
    assert_eq!(first.to_string().trim(), "1");
    assert_eq!(eval(&var("stamp"), &scope).unwrap(), first);
    assert_eq!(eval(&var("twice"), &scope).unwrap().to_string().replace(' ', ""), "11");
    assert_eq!(std::fs::read_to_string(fixture.root().join("count.txt")).unwrap(), "x\n");

    // A new run (a new module scope) evaluates again.
    let module = fixture.module();
    let again = eval(&var("stamp"), &Scope { module: &module, locals: &[] }).unwrap();
    assert_eq!(again.to_string().trim(), "2");
}

#[test]
fn variable_cycles_are_errors() {
    let fixture = Fixture::new().with_variables(vec![
        variable("a", add(s("x"), var("b"))),
        variable("b", var("c")),
        variable("c", at(var("a"), 30, 31)),
        variable("selfish", at(var("selfish"), 50, 57)),
    ]);
    let e = run_in(&fixture, &[], &var("a")).unwrap_err();
    assert_eq!(e.message, "variable `a` depends on itself: `a` -> `b` -> `c` -> `a`");
    assert_eq!(e.span, Some(Span::new(FileId(0), 30, 31)));
    let e = run_in(&fixture, &[], &var("selfish")).unwrap_err();
    assert_eq!(e.message, "variable `selfish` refers to itself");
    assert_eq!(e.span, Some(Span::new(FileId(0), 50, 57)));
    // The failure is remembered rather than re-evaluated into a different error.
    let module = fixture.module();
    let scope = Scope { module: &module, locals: &[] };
    let first = eval(&var("b"), &scope).unwrap_err();
    assert_eq!(eval(&var("b"), &scope).unwrap_err(), first);
}

#[test]
fn unknown_names_get_suggestions() {
    let fixture = Fixture::new().with_variables(vec![variable("version", s("1")), variable("out_dir", s("out"))]);
    let locals = [local("replicas", 2_i64), Local { secret: true, ..local("token", "hunter2") }];
    let e = run_in(&fixture, &locals, &at(var("versoin"), 5, 12)).unwrap_err();
    assert_eq!(e.message, "unknown variable `versoin`");
    assert_eq!(e.help.as_deref(), Some("did you mean `version`?"));
    assert_eq!(e.span, Some(Span::new(FileId(0), 5, 12)));
    let e = run_in(&fixture, &locals, &var("replica")).unwrap_err();
    assert_eq!(e.help.as_deref(), Some("did you mean `replicas`?"));
    let e = run_in(&fixture, &locals, &var("out-dir")).unwrap_err();
    assert_eq!(e.help.as_deref(), Some("did you mean `out_dir`?"));
    assert_eq!(run_in(&fixture, &locals, &var("zzz")).unwrap_err().help, None);
    // Secrets are never suggested.
    assert_eq!(run_in(&fixture, &locals, &var("tokem")).unwrap_err().help, None);
    // A function used without parentheses.
    let e = run_in(&fixture, &locals, &var("os")).unwrap_err();
    assert_eq!(e.message, "unknown variable `os`");
    assert_eq!(e.help.as_deref(), Some("`os` is a function: call it as `os()`"));
}

#[test]
fn secrets_cannot_be_read() {
    let fixture = Fixture::new();
    let locals = [Local { secret: true, ..local("api-token", "hunter2") }];
    let e = run_in(&fixture, &locals, &add(s("Bearer "), var("api-token"))).unwrap_err();
    assert_eq!(e.message, "secret parameter `api-token` cannot be used in an expression");
    assert!(e.help.as_deref().unwrap().contains("$api_token"));
    assert!(!format!("{e:?}").contains("hunter2"));
}

// ---- constant evaluation --------------------------------------------------

#[test]
fn constant_mode_evaluates_pure_expressions() {
    let fixture = Fixture::constant().with_variables(vec![variable("base", s("out"))]);
    let get = |e: Expr| run_in(&fixture, &[], &e);
    assert_eq!(
        get(bin(BinaryOp::Join, var("base"), call("os", vec![]))).unwrap(),
        Value::from(format!("out/{}", std::env::consts::OS))
    );
    assert!(matches!(get(call("num_cpus", vec![])).unwrap(), Value::Int(_)));
    assert_eq!(get(call("uppercase", vec![s("x")])).unwrap(), Value::from("X"));
    assert_eq!(get(call("module_dir", vec![])).unwrap(), Value::from(fixture.root().to_str().unwrap()));
    assert_eq!(get(call("jigfile_dir", vec![])).unwrap(), Value::from(fixture.root().to_str().unwrap()));
    assert_eq!(get(if_(boolean(true), list(vec![int(1)]), list(vec![]))).unwrap(), Value::List(vec![Value::Int(1)]));
}

#[test]
fn constant_mode_refuses_the_outside_world() {
    if super::skip_without_sh() {
        return;
    }
    let fixture = Fixture::constant().with_variables(vec![variable("rev", tick("git rev-parse HEAD"))]);
    let locals = [Local { value: None, ..local("target", "") }];
    let impure = [
        tick("echo hi"),
        call("env", vec![s("PATH")]),
        call("env", vec![s("PATH"), s("x")]),
        call("invocation_dir", vec![]),
        call("absolute_path", vec![s("x")]),
        call("path_exists", vec![s("x")]),
        call("error", vec![s("x")]),
        var("rev"),
        var("target"),
        add(s("v"), var("rev")),
    ];
    for e in impure {
        let error = run_in(&fixture, &locals, &e).unwrap_err();
        assert!(error.not_const, "{e:?} -> {error:?}");
    }
    // Real mistakes are still real errors.
    let error = run_in(&fixture, &locals, &super::not(int(1))).unwrap_err();
    assert!(!error.not_const);
    let error = run_in(&fixture, &locals, &var("nope")).unwrap_err();
    assert!(!error.not_const);
}

// ---- error rendering ------------------------------------------------------

#[test]
fn errors_render_as_path_line_col() {
    let mut sources = SourceMap::new();
    let text = "x := 1\ny := \"é\" + versoin\n";
    let file = sources.add("/project/sub/tasks.jig", text);
    let start = text.find("versoin").unwrap();
    let fixture = Fixture::new().with_variables(vec![variable("version", s("1"))]);
    let mut e = var("versoin");
    e.span = Span::new(file, start, start + 7);
    let error = run_in(&fixture, &[], &e).unwrap_err();
    assert_eq!(
        error.render(&sources, std::path::Path::new("/project")),
        "sub/tasks.jig:2:12: unknown variable `versoin`\nhelp: did you mean `version`?"
    );
    assert_eq!(
        error.render(&sources, std::path::Path::new("/elsewhere")),
        "/project/sub/tasks.jig:2:12: unknown variable `versoin`\nhelp: did you mean `version`?"
    );
}
