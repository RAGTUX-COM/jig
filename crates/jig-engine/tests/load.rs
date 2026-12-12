//! Finding jigfiles and resolving modules and imports.

mod common;

use common::{Fixture, project};
use jig_engine::{Project, find_jigfile};

#[test]
fn find_jigfile_searches_upward() {
    let fixture = Fixture::new(&[("jigfile", "a:\n"), ("sub/deep/file.txt", "")]);
    let expected = fixture.path("jigfile");
    assert_eq!(find_jigfile(&fixture.root), Some(expected.clone()));
    assert_eq!(find_jigfile(&fixture.path("sub")), Some(expected.clone()));
    assert_eq!(find_jigfile(&fixture.path("sub/deep")), Some(expected.clone()));
    // Starting from a file searches from its directory.
    assert_eq!(find_jigfile(&fixture.path("sub/deep/file.txt")), Some(expected));
}

#[test]
fn find_jigfile_accepts_every_name_and_prefers_the_nearest() {
    for name in ["jigfile", "Jigfile", ".jigfile"] {
        let fixture = Fixture::new(&[(name, "a:\n"), ("sub/x", "")]);
        let found = find_jigfile(&fixture.path("sub")).unwrap();
        assert_eq!(found.parent().unwrap(), fixture.root);
        assert!(found.file_name().unwrap().to_str().unwrap().eq_ignore_ascii_case(name), "{found:?}");
    }
    let fixture = Fixture::new(&[("jigfile", "outer:\n"), ("sub/.jigfile", "inner:\n"), ("sub/deeper/x", "")]);
    assert_eq!(find_jigfile(&fixture.path("sub/deeper")), Some(fixture.path("sub/.jigfile")));
    // A directory named `jigfile` is not a jigfile.
    let fixture = Fixture::new(&[("jigfile", "a:\n"), ("sub/jigfile/x", "")]);
    assert_eq!(find_jigfile(&fixture.path("sub")), Some(fixture.path("jigfile")));
}

#[test]
fn find_jigfile_can_find_nothing() {
    let fixture = Fixture::new(&[("sub/x", "")]);
    // Whatever lies above the temporary directory, nothing in it matches.
    let found = find_jigfile(&fixture.path("sub"));
    assert!(found.is_none_or(|p| !p.starts_with(&fixture.root)));
}

#[test]
fn a_missing_root_file_is_a_load_error() {
    let fixture = Fixture::new(&[]);
    let problems = fixture.load_err();
    let problem = problems.only();
    assert!(
        problem.message.starts_with(&format!("could not read `{}`: ", fixture.path("jigfile").display())),
        "{}",
        problem.message
    );
    assert!(problem.labels.is_empty());
}

#[test]
fn parse_errors_are_load_errors() {
    let problems = project("build:\n    echo ok\n\nthis is not valid ((\n").load_err();
    assert!(!problems.errors().is_empty());
    let first = &problems.diagnostics[0];
    assert!(first.is_error());
    let span = first.primary_span().expect("a syntax error points at the source");
    assert_eq!(problems.sources.get(span.file).line_col(span.start as usize).0, 4);
}

#[test]
fn modules_resolve_in_all_three_layouts() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = Fixture::new(&[
        ("jigfile", "mod flat\nmod nested\nmod rooted\nmod custom \"tools/extra.jig\"\nmod dir \"tools/dirmod\"\n"),
        ("flat.jig", "where:\n    pwd\n"),
        ("nested/mod.jig", "where:\n    pwd\n"),
        ("rooted/jigfile", "where:\n    pwd\n"),
        ("tools/extra.jig", "where:\n    pwd\n"),
        ("tools/dirmod/mod.jig", "where:\n    pwd\n"),
    ]);
    let project = fixture.load();
    let sources: Vec<_> = project.schema().root.modules.iter().map(|m| (m.name.clone(), m.source.clone())).collect();
    assert_eq!(
        sources,
        vec![
            ("flat".to_string(), fixture.path("flat.jig")),
            ("nested".to_string(), fixture.path("nested/mod.jig")),
            ("rooted".to_string(), fixture.path("rooted/jigfile")),
            ("custom".to_string(), fixture.path("tools/extra.jig")),
            ("dir".to_string(), fixture.path("tools/dirmod/mod.jig")),
        ]
    );
    // Each module's recipes run in the directory of the module's file.
    for (module, dir) in
        [("flat", ""), ("nested", "nested"), ("rooted", "rooted"), ("custom", "tools"), ("dir", "tools/dirmod")]
    {
        let outcome = fixture.run(&format!("{module} where"));
        outcome.assert_success();
        assert_eq!(outcome.stdout().trim(), fixture.path(dir).to_str().unwrap().trim_end_matches('/'), "{module}");
    }
}

#[test]
fn nested_modules_resolve_relative_to_the_declaring_file() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = Fixture::new(&[
        ("jigfile", "mod ops\n"),
        ("ops/mod.jig", "mod db\n"),
        ("ops/db.jig", "migrate:\n    echo migrating\n"),
    ]);
    let project = fixture.load();
    let recipe = project.schema().recipe(&["ops", "db", "migrate"]).unwrap();
    assert_eq!(recipe.path, ["ops", "db", "migrate"]);
    assert_eq!(recipe.source.file, fixture.path("ops/db.jig"));
    assert_eq!(fixture.run("ops db migrate").stdout(), "migrating\n");
}

#[test]
fn a_missing_module_lists_the_paths_tried() {
    let fixture = project("mod db\n\nbuild:\n    echo ok\n");
    let problem = fixture.load_err().only();
    assert_eq!(problem.message, "module `db` not found");
    assert_eq!(problem.primary(), "db");
    assert_eq!(
        problem.notes,
        vec![
            format!("tried `{}`", fixture.path("db.jig").display()),
            format!("tried `{}`", fixture.path("db/mod.jig").display()),
            format!("tried `{}`", fixture.path("db/jigfile").display()),
        ]
    );
    assert!(problem.help().contains("db.jig"));

    // With an explicit path, that path is what was tried, and nothing else.
    let fixture = project("mod db \"tasks/database.jig\"\n");
    let problem = fixture.load_err().only();
    assert_eq!(problem.message, "module `db` not found");
    assert_eq!(problem.primary(), "\"tasks/database.jig\"");
    assert_eq!(problem.notes, [format!("tried `{}`", fixture.path("tasks/database.jig").display())]);
    assert_eq!(problem.help, None);
    let fixture = project("mod m \"m.jig\"\n");
    assert_eq!(fixture.load_err().only().notes, [format!("tried `{}`", fixture.path("m.jig").display())]);

    // Unless it names a directory: then the module file is looked for inside.
    let fixture = Fixture::new(&[("jigfile", "mod db \"tasks\"\n"), ("tasks/unrelated.txt", "")]);
    let problem = fixture.load_err().only();
    assert_eq!(
        problem.notes,
        [
            format!("tried `{}`", fixture.path("tasks/mod.jig").display()),
            format!("tried `{}`", fixture.path("tasks/jigfile").display()),
        ]
    );
}

#[test]
fn every_missing_module_is_reported() {
    let problems = project("mod one\nmod two\n").load_err();
    assert_eq!(problems.errors(), ["module `one` not found", "module `two` not found"]);
}

#[test]
fn imports_add_items_to_the_importing_module() {
    if common::skip_without_sh() {
        return;
    }
    let fixture = Fixture::new(&[
        ("jigfile", "import \"shared/common.jig\"\n\nbuild: prepare\n    echo \"building {{flavour}}\"\n"),
        ("shared/common.jig", "flavour := \"vanilla\"\n\nprepare:\n    echo \"preparing in $(basename \"$(pwd)\")\"\n"),
    ]);
    let project = fixture.load();
    let names: Vec<_> = project.schema().root.recipes.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["prepare", "build"]);
    assert_eq!(project.schema().recipe(&["prepare"]).unwrap().source.file, fixture.path("shared/common.jig"));
    assert!(project.schema().root.modules.is_empty());
    // An imported recipe runs in the directory of the file that defines it.
    let outcome = fixture.run("build");
    outcome.assert_success();
    assert_eq!(outcome.stdout(), "preparing in shared\nbuilding vanilla\n");
}

#[test]
fn imports_nest_and_resolve_relative_to_the_importing_file() {
    let fixture = Fixture::new(&[
        ("jigfile", "import \"a/one.jig\"\n"),
        ("a/one.jig", "import \"b/two.jig\"\none:\n    echo 1\n"),
        ("a/b/two.jig", "two:\n    echo 2\n"),
    ]);
    let project = fixture.load();
    let names: Vec<_> = project.schema().root.recipes.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["two", "one"]);
}

#[test]
fn a_missing_import_is_an_error() {
    let fixture = project("import \"nope.jig\"\n");
    let problem = fixture.load_err().only();
    assert_eq!(problem.message, "imported file `nope.jig` not found");
    assert_eq!(problem.primary(), "\"nope.jig\"");
    assert_eq!(problem.notes, vec![format!("tried `{}`", fixture.path("nope.jig").display())]);
}

#[test]
fn import_cycles_are_errors() {
    let fixture = Fixture::new(&[
        ("jigfile", "import \"a.jig\"\n"),
        ("a.jig", "import \"b.jig\"\n"),
        ("b.jig", "import \"a.jig\"\n"),
    ]);
    let problem = fixture.load_err().only();
    assert!(problem.message.starts_with("import cycle: "), "{}", problem.message);
    assert_eq!(problem.primary(), "\"a.jig\"");
    assert_eq!(problem.lines, [1]);
    assert!(problem.notes[0].contains("a.jig` -> `"), "{:?}", problem.notes);

    let problem = project("import \"jigfile\"\n").load_err().only();
    assert!(problem.message.starts_with("import cycle: "), "{}", problem.message);
}

#[test]
fn module_cycles_are_errors() {
    let fixture = Fixture::new(&[("jigfile", "mod a\n"), ("a.jig", "mod back \"jigfile\"\n")]);
    let problem = fixture.load_err().only();
    assert!(problem.message.starts_with("module cycle: "), "{}", problem.message);
    assert_eq!(problem.primary(), "back");
}

#[test]
fn errors_in_modules_point_into_the_module_file() {
    let fixture = Fixture::new(&[("jigfile", "mod db\n"), ("db.jig", "migrate: nope\n    echo hi\n")]);
    let problems = fixture.load_err();
    let problem = problems.only();
    assert_eq!(problem.message, "unknown recipe `nope`");
    let span = problems.diagnostics[0].primary_span().unwrap();
    assert_eq!(problems.sources.get(span.file).path(), fixture.path("db.jig"));
    // Both files are available for rendering.
    assert_eq!(problems.sources.files().count(), 2);
}

#[test]
fn the_source_map_holds_every_loaded_file() {
    let fixture =
        Fixture::new(&[("jigfile", "mod db\nimport \"extra.jig\"\n"), ("db.jig", "a:\n"), ("extra.jig", "b:\n")]);
    let project = fixture.load();
    let mut paths: Vec<_> = project.sources().files().map(|(_, f)| f.path().to_path_buf()).collect();
    paths.sort();
    assert_eq!(paths, [fixture.path("db.jig"), fixture.path("extra.jig"), fixture.path("jigfile")]);
    assert_eq!(project.schema().jigfile, fixture.path("jigfile"));
}

#[test]
fn a_relative_jigfile_path_is_made_absolute() {
    // `Project::load` is given whatever `--file` said.
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let demo = manifest.join("../../examples/demo/jigfile");
    let project = Project::load(&demo).unwrap_or_else(|e| panic!("{}", common::render(&e.sources, &e.diagnostics)));
    assert!(project.schema().jigfile.is_absolute());
    assert!(project.schema().root.source.is_absolute());
}

#[test]
fn project_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Project>();
    assert_send_sync::<jig_engine::RunOptions>();
}
