use super::*;
use crate::eval::Scope;
use crate::render::{Rendered, Variables, forward, render_body};
use crate::shlex::WordFlags;
use jig_model::ScriptValue;
use jig_model::ast::{Body, Fragment, InterpKind, Interpolation};

fn text(t: &str) -> Fragment {
    Fragment::Text(Spanned::new(t.to_string(), span()))
}

fn quoted(e: Expr) -> Fragment {
    Fragment::Interpolation(Interpolation { kind: InterpKind::Quoted(e), span: span() })
}

fn raw(e: Expr) -> Fragment {
    Fragment::Interpolation(Interpolation { kind: InterpKind::Raw(e), span: span() })
}

fn fwd(name: &str) -> Fragment {
    Fragment::Interpolation(Interpolation {
        kind: InterpKind::Forward(Spanned::new(name.to_string(), Span::new(FileId(0), 40, 40 + name.len()))),
        span: span(),
    })
}

fn body(fragments: Vec<Fragment>) -> Body {
    Body { fragments, span: span() }
}

fn render(fixture: &Fixture, locals: &[Local], fragments: Vec<Fragment>) -> Result<Rendered, String> {
    let module = fixture.module();
    render_body(&body(fragments), &Scope { module: &module, locals }).map_err(|e| e.message)
}

/// The script alone.
fn script(fixture: &Fixture, locals: &[Local], fragments: Vec<Fragment>) -> String {
    render(fixture, locals, fragments).unwrap().script
}

/// The variables as `name=value` pairs.
fn pairs(values: &[ScriptValue]) -> Vec<(&str, &str)> {
    values.iter().map(|v| (v.name.as_str(), v.value.as_str())).collect()
}

/// Run `rendered` with `sh`, its variables in the environment.
fn sh(rendered: &Rendered) -> std::process::Output {
    std::process::Command::new("sh")
        .arg("-c")
        .arg(&rendered.script)
        .envs(rendered.values.iter().map(|v| (&v.name, &v.value)))
        .output()
        .unwrap()
}

#[test]
fn text_is_copied_verbatim() {
    let fixture = Fixture::new();
    let empty = render(&fixture, &[], vec![]).unwrap();
    assert_eq!(empty.script, "");
    assert!(empty.values.is_empty());
    let text_only = "set -x\necho \"$HOME\" '{{' $(date)\n\n  indented\n";
    let rendered = render(&fixture, &[], vec![text(text_only)]).unwrap();
    assert_eq!(rendered.script, text_only);
    assert!(rendered.values.is_empty());
}

#[test]
fn a_value_is_passed_in_a_variable_whatever_its_type() {
    let fixture = Fixture::new();
    let locals = [
        local("word", "plain"),
        local("spaced", "two words"),
        local("empty", ""),
        local("nasty", "it's $HOME; *"),
        local("count", 4_i64),
        local("ratio", 0.5),
        local("flag", true),
    ];
    for (name, value) in [
        ("word", "plain"),
        ("spaced", "two words"),
        ("empty", ""),
        ("nasty", "it's $HOME; *"),
        ("count", "4"),
        ("ratio", "0.5"),
        ("flag", "true"),
    ] {
        let rendered = render(&fixture, &locals, vec![text("run "), quoted(var(name)), text(" end")]).unwrap();
        // Braces and double quotes always, the empty string included.
        assert_eq!(rendered.script, format!("run \"${{__jig_{name}}}\" end"));
        assert_eq!(pairs(&rendered.values), [(format!("__jig_{name}").as_str(), value)]);
    }
}

#[test]
fn a_list_is_a_word_for_each_item() {
    let fixture = Fixture::new();
    let locals = [
        local("files", strings(&["a.rs", "b c.rs", ""])),
        local("one", strings(&["only"])),
        local("none", strings(&[])),
        local("nested", Value::List(vec![Value::from("a"), strings(&["b", "c d"]), Value::Int(3)])),
    ];
    let one = |name: &str| render(&fixture, &locals, vec![text("run "), quoted(var(name)), text(" end")]).unwrap();

    let files = one("files");
    assert_eq!(files.script, "run \"${__jig_files_1}\" \"${__jig_files_2}\" \"${__jig_files_3}\" end");
    assert_eq!(pairs(&files.values), [("__jig_files_1", "a.rs"), ("__jig_files_2", "b c.rs"), ("__jig_files_3", "")]);

    assert_eq!(one("one").script, "run \"${__jig_one_1}\" end");
    assert_eq!(pairs(&one("one").values), [("__jig_one_1", "only")]);

    // No items: no words, and no variables.
    assert_eq!(one("none").script, "run  end");
    assert!(one("none").values.is_empty());
    // Touching other text, an empty word stands in for it.
    let glued = render(&fixture, &locals, vec![text("run -o"), quoted(var("none")), text(";")]).unwrap();
    assert_eq!(glued.script, "run -o'';");

    let nested = one("nested");
    assert_eq!(
        nested.script,
        "run \"${__jig_nested_1}\" \"${__jig_nested_2}\" \"${__jig_nested_3}\" \"${__jig_nested_4}\" end"
    );
    assert_eq!(nested.values.iter().map(|v| v.value.as_str()).collect::<Vec<_>>(), ["a", "b", "c d", "3"]);
}

#[test]
fn the_reference_is_written_for_its_place() {
    let fixture = Fixture::new();
    let locals = [local("v", "a value"), local("list", strings(&["a b", "c"])), local("none", strings(&[]))];
    let fragments = |name: &str| {
        vec![
            text("echo "),
            quoted(var(name)),
            text(" \"in "),
            quoted(var(name)),
            text(" double\" 'in "),
            quoted(var(name)),
            text(" single' x="),
            quoted(var(name)),
            text(" # in "),
            quoted(var(name)),
            text(" a comment\ncat <<EOF\nin "),
            quoted(var(name)),
            text(" a document\nEOF\necho \"$(echo "),
            quoted(var(name)),
            text(")\" ${unset:-"),
            quoted(var(name)),
            text("}\n"),
        ]
    };
    let scalar = render(&fixture, &locals, fragments("v")).unwrap();
    assert_eq!(
        scalar.script,
        "echo \"${__jig_v}\" \"in ${__jig_v} double\" 'in '\"${__jig_v}\"' single' x=\"${__jig_v}\" \
         # in \"${__jig_v}\" a comment\ncat <<EOF\nin ${__jig_v} a document\nEOF\n\
         echo \"$(echo \"${__jig_v}\")\" ${unset:-\"${__jig_v}\"}\n"
    );
    // One variable, however often it is used.
    assert_eq!(pairs(&scalar.values), [("__jig_v", "a value")]);

    // A list is one word per item where words are separate, and its items
    // joined by spaces in one variable everywhere else.
    let list = render(&fixture, &locals, fragments("list")).unwrap();
    assert_eq!(
        list.script,
        "echo \"${__jig_list_1}\" \"${__jig_list_2}\" \"in ${__jig_list} double\" 'in '\"${__jig_list}\"' single' \
         x=\"${__jig_list}\" # in \"${__jig_list}\" a comment\ncat <<EOF\nin ${__jig_list} a document\nEOF\n\
         echo \"$(echo \"${__jig_list_1}\" \"${__jig_list_2}\")\" ${unset:-\"${__jig_list}\"}\n"
    );
    assert_eq!(
        pairs(&list.values),
        [("__jig_list_1", "a b"), ("__jig_list_2", "c"), ("__jig_list", "a b c")],
        "in order of first use"
    );

    let none = render(&fixture, &locals, fragments("none")).unwrap();
    assert_eq!(
        none.script,
        "echo  \"in ${__jig_none} double\" 'in '\"${__jig_none}\"' single' x=\"${__jig_none}\" \
         # in \"${__jig_none}\" a comment\ncat <<EOF\nin ${__jig_none} a document\nEOF\n\
         echo \"$(echo )\" ${unset:-\"${__jig_none}\"}\n"
    );
    assert_eq!(pairs(&none.values), [("__jig_none", "")]);
}

#[test]
fn variables_are_named_after_identifiers() {
    let fixture = Fixture::new().with_variables(vec![variable("homelab", s("admin@server"))]);
    let locals = [
        local("dry-run", "yes"),
        local("dry_run", "no"),
        local("tag", strings(&["a", "b"])),
        local("tag_1", "one"),
        local("tag_2", "two"),
        local("a-b-c", "abc"),
    ];
    let rendered = render(
        &fixture,
        &locals,
        vec![
            text("ssh "),
            quoted(var("homelab")),
            text(" "),
            quoted(var("dry-run")),
            text(" "),
            quoted(var("dry_run")),
            text(" "),
            quoted(var("dry-run")),
            text(" "),
            quoted(var("dry_run")),
            text(" "),
            quoted(var("tag_1")),
            text(" "),
            quoted(var("tag")),
            text(" "),
            quoted(var("tag_2")),
            text(" "),
            quoted(var("a-b-c")),
            text(" "),
            quoted(var("homelab")),
        ],
    )
    .unwrap();
    assert_eq!(
        rendered.script,
        "ssh \"${__jig_homelab}\" \"${__jig_dry_run}\" \"${__jig_1}\" \"${__jig_dry_run}\" \"${__jig_1}\" \
         \"${__jig_tag_1}\" \"${__jig_2_1}\" \"${__jig_2_2}\" \"${__jig_tag_2}\" \"${__jig_a_b_c}\" \
         \"${__jig_homelab}\""
    );
    assert_eq!(
        pairs(&rendered.values),
        [
            ("__jig_homelab", "admin@server"),
            ("__jig_dry_run", "yes"),
            // Taken by `dry-run`: the second identifier gets a number.
            ("__jig_1", "no"),
            ("__jig_tag_1", "one"),
            // The items of `tag` would be `__jig_tag_1`, `__jig_tag_2`.
            ("__jig_2_1", "a"),
            ("__jig_2_2", "b"),
            ("__jig_tag_2", "two"),
            ("__jig_a_b_c", "abc"),
        ]
    );
    let names: std::collections::HashSet<_> = rendered.values.iter().map(|v| &v.name).collect();
    assert_eq!(names.len(), rendered.values.len(), "no name is used twice");
}

#[test]
fn other_expressions_are_numbered_in_order() {
    if super::skip_without_sh() {
        return;
    }
    let fixture = Fixture::new().with_variables(vec![variable("registry", s("registry.example.com"))]);
    let locals = [local("tag", "v1 beta")];
    let fragments = vec![
        text("docker push "),
        quoted(add(add(var("registry"), s("/demo:")), var("tag"))),
        text("\necho "),
        quoted(call("uppercase", vec![var("tag")])),
        text(" "),
        quoted(var("tag")),
        text(" "),
        raw(var("tag")),
        text(" "),
        quoted(tick("echo from-backtick")),
        text(" "),
        // The same expression again is another interpolation.
        quoted(call("uppercase", vec![var("tag")])),
        text(" "),
        quoted(s("a literal")),
    ];
    let rendered = render(&fixture, &locals, fragments).unwrap();
    assert_eq!(
        rendered.script,
        "docker push \"${__jig_1}\"\necho \"${__jig_2}\" \"${__jig_tag}\" v1 beta \"${__jig_3}\" \"${__jig_4}\" \
         \"${__jig_5}\""
    );
    assert_eq!(
        pairs(&rendered.values),
        [
            ("__jig_1", "registry.example.com/demo:v1 beta"),
            ("__jig_2", "V1 BETA"),
            ("__jig_tag", "v1 beta"),
            ("__jig_3", "from-backtick"),
            ("__jig_4", "V1 BETA"),
            ("__jig_5", "a literal"),
        ]
    );
}

#[test]
fn raw_interpolation_is_verbatim() {
    let fixture = Fixture::new();
    let locals = [local("cmd", "echo $HOME | wc -c"), local("files", strings(&["a b", "c"])), local("n", 3_i64)];
    let rendered = render(&fixture, &locals, vec![raw(var("cmd"))]).unwrap();
    assert_eq!(rendered.script, "echo $HOME | wc -c");
    assert!(rendered.values.is_empty(), "no variable for text that is inserted");
    assert_eq!(script(&fixture, &locals, vec![text("ls "), raw(var("files"))]), "ls a b c");
    assert_eq!(script(&fixture, &locals, vec![text("x"), raw(var("n"))]), "x3");
}

#[test]
fn forwarding_every_type() {
    let plain = |name: &'static str, value: &Value| {
        let mut variables = Variables::default();
        let words = forward(&mut variables, name, value, false, WordFlags::default(), span()).unwrap();
        let values: Vec<_> = variables.finish().0.into_iter().map(|v| format!("{}={}", v.name, v.value)).collect();
        (words, values.join(","))
    };
    let words = |text: &str, values: &str| (text.to_string(), values.to_string());
    // A flag is its own text: there is no value to pass.
    assert_eq!(plain("release", &Value::Bool(true)), words("--release", ""));
    assert_eq!(plain("release", &Value::Bool(false)), words("", ""));
    assert_eq!(plain("dry-run", &Value::Bool(true)), words("--dry-run", ""));
    assert_eq!(plain("jobs", &Value::Int(4)), words("--jobs \"${__jig_jobs}\"", "__jig_jobs=4"));
    assert_eq!(plain("jobs", &Value::Int(0)), words("--jobs \"${__jig_jobs}\"", "__jig_jobs=0"));
    assert_eq!(plain("ratio", &Value::Float(0.5)), words("--ratio \"${__jig_ratio}\"", "__jig_ratio=0.5"));
    assert_eq!(plain("name", &Value::from("two words")), words("--name \"${__jig_name}\"", "__jig_name=two words"));
    assert_eq!(plain("name", &Value::from("it's")), words("--name \"${__jig_name}\"", "__jig_name=it's"));
    assert_eq!(plain("name", &Value::from("")), words("", ""));
    assert_eq!(
        plain("tag", &strings(&["a", "b c"])),
        words("--tag \"${__jig_tag_1}\" --tag \"${__jig_tag_2}\"", "__jig_tag_1=a,__jig_tag_2=b c")
    );
    assert_eq!(plain("tag", &strings(&["only"])), words("--tag \"${__jig_tag_1}\"", "__jig_tag_1=only"));
    assert_eq!(plain("tag", &strings(&[])), words("", ""));
    // An empty list item is still an item.
    assert_eq!(plain("tag", &strings(&[""])), words("--tag \"${__jig_tag_1}\"", "__jig_tag_1="));
    assert_eq!(
        plain("log-level", &Value::from("debug")),
        words("--log-level \"${__jig_log_level}\"", "__jig_log_level=debug")
    );
}

#[test]
fn forwarding_a_negatable_flag() {
    let negatable = |name: &'static str, value: &Value| {
        forward(&mut Variables::default(), name, value, true, WordFlags::default(), span()).unwrap()
    };
    // A flag that may default to true is switched off with `--no-name`.
    assert_eq!(negatable("color", &Value::Bool(true)), "--color");
    assert_eq!(negatable("color", &Value::Bool(false)), "--no-color");
    assert_eq!(negatable("dry-run", &Value::Bool(false)), "--no-dry-run");
    // Only flags are negatable; other values forward as usual.
    assert_eq!(negatable("name", &Value::from("")), "");
    assert_eq!(negatable("jobs", &Value::Int(0)), "--jobs \"${__jig_jobs}\"");
}

#[test]
fn forwarding_in_a_body() {
    let fixture = Fixture::new();
    let locals = [
        local("env", "prod"),
        option("replicas", 4_i64),
        option("tag", strings(&["a", "b c"])),
        option("dry-run", true),
        option("verbose", false),
        option("message", ""),
        negatable("color", false),
        negatable("cache", true),
    ];
    let fragments = vec![
        text("./deploy \"$env\" "),
        fwd("replicas"),
        text(" "),
        fwd("tag"),
        text(" "),
        fwd("dry-run"),
        text(" "),
        fwd("verbose"),
        text(" "),
        fwd("message"),
        text("| "),
        fwd("color"),
        text(" "),
        fwd("cache"),
        text(" "),
        quoted(var("replicas")),
        text("\n"),
    ];
    let rendered = render(&fixture, &locals, fragments).unwrap();
    assert_eq!(
        rendered.script,
        "./deploy \"$env\" --replicas \"${__jig_replicas}\" --tag \"${__jig_tag_1}\" --tag \"${__jig_tag_2}\" \
         --dry-run  | --no-color --cache \"${__jig_replicas}\"\n"
    );
    // `{{--replicas}}` and `{{replicas}}` read the same variable.
    assert_eq!(pairs(&rendered.values), [("__jig_replicas", "4"), ("__jig_tag_1", "a"), ("__jig_tag_2", "b c")]);
}

#[test]
fn forwarding_errors() {
    let fixture = Fixture::new();
    let locals = [local("env", "prod"), option("level", "debug"), Local { secret: true, ..option("token", "hunter2") }];
    let message = |fragments: Vec<Fragment>| render(&fixture, &locals, fragments).err().unwrap();
    assert_eq!(message(vec![fwd("env")]), "`{{--env}}` does not name an option of this recipe");
    assert_eq!(message(vec![fwd("nope")]), "`{{--nope}}` does not name an option of this recipe");
    assert_eq!(message(vec![fwd("token")]), "secret parameter `token` cannot be used in an expression");
    // Separate words have no place in quotes, or after `name=`, where the
    // second word would be run as a command.
    assert_eq!(
        message(vec![text("echo \""), fwd("level"), text("\"")]),
        "`{{--level}}` forwards an option as separate words, which it cannot do inside double quotes or a \
         here-document"
    );
    assert_eq!(
        message(vec![text("FLAGS="), fwd("level"), text(" make")]),
        "`{{--level}}` forwards an option as separate words, which it cannot do in the value of an assignment"
    );
    assert_eq!(
        message(vec![text("echo ${x:-"), fwd("level"), text("}")]),
        "`{{--level}}` forwards an option as separate words, which it cannot do in the value of an assignment"
    );

    let module = fixture.module();
    let error =
        render_body(&body(vec![text("x "), fwd("nope")]), &Scope { module: &module, locals: &locals }).err().unwrap();
    assert_eq!(error.span, Some(Span::new(FileId(0), 40, 44)));
}

#[test]
fn secrets_cannot_be_interpolated() {
    let fixture = Fixture::new();
    let locals = [Local { secret: true, ..local("token", "hunter2") }];
    for fragment in [quoted(var("token")), raw(var("token")), quoted(add(s("t="), var("token")))] {
        let message = render(&fixture, &locals, vec![text("curl -H "), fragment]).err().unwrap();
        assert_eq!(message, "secret parameter `token` cannot be used in an expression");
    }
}

#[test]
fn evaluation_errors_stop_rendering() {
    let fixture = Fixture::new();
    assert_eq!(
        render(&fixture, &[], vec![text("echo "), quoted(var("missing"))]).err().unwrap(),
        "unknown variable `missing`"
    );
}

#[test]
fn a_value_with_a_nul_character_cannot_be_passed() {
    let fixture = Fixture::new();
    let locals = [local("v", "a\0b"), local("list", strings(&["fine", "not\0fine"]))];
    for name in ["v", "list"] {
        assert_eq!(
            render(&fixture, &locals, vec![text("echo "), quoted(var(name))]).err().unwrap(),
            "the value contains a NUL character, which cannot be passed to a script"
        );
    }
}

/// Rendered scripts mean what they say when a real shell runs them.
#[test]
fn rendered_script_round_trips_through_sh() {
    if !have("sh") {
        eprintln!("sh not available; skipping");
        return;
    }
    let fixture = Fixture::new();
    let nasty = "it's a \"test\" $HOME `id` $(id) *\nline two\t\\";
    let locals =
        [local("value", nasty), option("tag", strings(&["a b", "*", "$x"])), local("files", strings(&["-n", "x y"]))];
    let fragments = vec![
        text("printf '<%s>' "),
        quoted(var("value")),
        text(" "),
        fwd("tag"),
        text(" "),
        quoted(var("files")),
        text(" \"in "),
        quoted(var("value")),
        text(" double\" 'in "),
        quoted(var("value")),
        text(" single'"),
    ];
    let rendered = render(&fixture, &locals, fragments).unwrap();
    assert!(!rendered.script.contains("test"), "no part of a value is in the script: {}", rendered.script);
    let out = sh(&rendered);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!("<{nasty}><--tag><a b><--tag><*><--tag><$x><-n><x y><in {nasty} double><in {nasty} single>")
    );
}

/// A script that changes the parameter's own variable still gets the
/// value that was passed through `{{name}}`.
#[test]
fn the_script_cannot_change_what_an_interpolation_means() {
    if !have("sh") {
        eprintln!("sh not available; skipping");
        return;
    }
    let fixture = Fixture::new();
    let locals = [local("name", "original")];
    let fragments =
        vec![text("name=changed; unset name; name=again; printf '%s|%s' "), quoted(var("name")), text(" \"$name\"")];
    let rendered = render(&fixture, &locals, fragments).unwrap();
    let out = std::process::Command::new("sh")
        .arg("-c")
        .arg(&rendered.script)
        .env("name", "original")
        .envs(rendered.values.iter().map(|v| (&v.name, &v.value)))
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "original|again");
}

// ---- integers where the shell evaluates a number -----------------------------

#[test]
fn an_integer_is_referred_to_where_the_shell_evaluates_a_number() {
    let fixture = Fixture::new();
    let fragments = |name: &str| {
        vec![
            text("echo $(( "),
            quoted(var(name)),
            text(" + 1 )) \"$(( 5-"),
            quoted(var(name)),
            text(" ))\"; arr["),
            quoted(var(name)),
            text("]=x; [[ "),
            quoted(var(name)),
            text(" -eq 1 ]]; RANDOM="),
            quoted(var(name)),
            text("; declare -i v="),
            quoted(var(name)),
            text("; let \"w = "),
            quoted(var(name)),
            text(" * 2\"; echo "),
            quoted(var(name)),
            text(" \""),
            quoted(var(name)),
            text("\""),
        ]
    };
    let expected = "echo $(( __jig_n + 1 )) \"$(( 5-__jig_n ))\"; arr[${__jig_n}]=x; [[ \"${__jig_n}\" -eq 1 ]]; \
                    RANDOM=\"${__jig_n}\"; declare -i v=\"${__jig_n}\"; let \"w = __jig_n * 2\"; \
                    echo \"${__jig_n}\" \"${__jig_n}\"";
    for (value, text) in
        [(5_i64, "5"), (0, "0"), (-3, "-3"), (i64::MAX, "9223372036854775807"), (i64::MIN, "-9223372036854775808")]
    {
        let rendered = render(&fixture, &[local("n", value)], fragments("n")).unwrap();
        // A reference in every place, never the digits; one variable for all.
        assert_eq!(rendered.script, expected);
        assert_eq!(pairs(&rendered.values), [("__jig_n", text)]);
    }
    // Another expression gets a number for a name, as anywhere.
    let rendered = render(
        &fixture,
        &[local("n", 5_i64)],
        vec![text("echo $(( "), quoted(add(var("n"), int(1))), text(" * 2 )) $(("), quoted(int(-7)), text("))")],
    )
    .unwrap();
    assert_eq!(rendered.script, "echo $(( __jig_1 * 2 )) $((__jig_2))");
    assert_eq!(pairs(&rendered.values), [("__jig_1", "6"), ("__jig_2", "-7")]);
}

/// Loading refuses whatever is not an integer by its type. Should a value
/// that is not one get this far all the same, it goes no further.
#[test]
fn nothing_but_an_integer_is_passed_where_the_shell_evaluates_a_number() {
    use crate::render::integer_text;
    assert_eq!(integer_text(&Value::Int(0)).as_deref(), Some("0"));
    assert_eq!(integer_text(&Value::Int(42)).as_deref(), Some("42"));
    assert_eq!(integer_text(&Value::Int(-3)).as_deref(), Some("-3"));
    assert_eq!(integer_text(&Value::Int(i64::MAX)).as_deref(), Some("9223372036854775807"));
    assert_eq!(integer_text(&Value::Int(i64::MIN)).as_deref(), Some("-9223372036854775808"));
    for value in [
        Value::from("1"),
        Value::from("a[$(touch MARK)]"),
        Value::from(""),
        Value::Float(1.0),
        Value::Bool(true),
        strings(&["1"]),
        Value::List(vec![Value::Int(1)]),
    ] {
        assert_eq!(integer_text(&value), None, "{value:?}");
    }

    // The renderer does not know types: here a string stands where the
    // loader would only have let an integer through.
    let fixture = Fixture::new();
    for (value, what) in [
        (Value::from("a[$(touch MARK)]"), "a string"),
        (Value::from("7"), "a string"),
        (Value::Float(7.0), "a number"),
        (Value::Bool(true), "a boolean"),
        (Value::List(vec![Value::Int(7)]), "a list"),
    ] {
        for body in [
            vec![text("echo $(( "), quoted(var("n")), text(" + 1 ))")],
            vec![text("arr["), quoted(var("n")), text("]=x")],
            vec![text("[[ "), quoted(var("n")), text(" -eq 1 ]]")],
            vec![text("RANDOM="), quoted(var("n"))],
            vec![text("let v="), quoted(add(var("n"), s(""))), text("+1")],
        ] {
            let locals = [Local { value: Some(value.clone()), ..local("n", 0_i64) }];
            let message = render(&fixture, &locals, body).err().unwrap();
            let expected = if message.contains("a string") && what != "a string" { "a string" } else { what };
            assert_eq!(
                message,
                format!(
                    "internal error: jig took this interpolation for an integer, and its value is {expected}; the \
                     script was not run"
                )
            );
            assert!(!message.contains("touch"), "the value itself is not in the message");
        }
    }
}
