//! Helpers shared by the integration tests: projects in temporary
//! directories, diagnostics lookup and a collecting event sink.
#![allow(dead_code)]

pub mod hostile;

use jig_engine::{LoadError, Project, RunOptions, StdioMode};
use jig_model::{
    CancelToken, ConfirmRequest, Diagnostic, EventSink, Invocation, RunEvent, Severity, SourceMap, StepStatus, Stream,
};
use std::path::{Path, PathBuf};

/// A project written to a temporary directory.
pub struct Fixture {
    // Held so the directory lives as long as the fixture.
    _dir: tempfile::TempDir,
    /// The (symlink-free) project directory.
    pub root: PathBuf,
}

impl Fixture {
    /// Write `files` (relative path, contents); the root file is `jigfile`.
    pub fn new(files: &[(&str, &str)]) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let fixture = Fixture { _dir: dir, root };
        for (path, contents) in files {
            fixture.write(path, contents);
        }
        fixture
    }

    pub fn write(&self, path: &str, contents: &str) {
        let full = self.root.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, contents).unwrap();
    }

    pub fn path(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }

    pub fn try_load(&self) -> Result<Project, LoadError> {
        Project::load(&self.root.join("jigfile"))
    }

    pub fn load(&self) -> Project {
        match self.try_load() {
            Ok(project) => project,
            Err(error) => panic!("the project should load:\n{}", render(&error.sources, &error.diagnostics)),
        }
    }

    pub fn load_err(&self) -> Problems {
        match self.try_load() {
            Ok(_) => panic!("the project should not load"),
            Err(error) => Problems { sources: error.sources, diagnostics: error.diagnostics },
        }
    }

    /// Options for a captured run invoked from the project directory.
    pub fn options(&self) -> RunOptions {
        self.options_in(&self.root)
    }

    pub fn options_in(&self, invocation_dir: &Path) -> RunOptions {
        RunOptions {
            invocation_dir: invocation_dir.to_path_buf(),
            stdio: StdioMode::Capture,
            dry_run: false,
            cancel: CancelToken::new(),
        }
    }
}

/// True (after saying so) when there is no `sh` to run scripts with; tests
/// that need one return early.
pub fn skip_without_sh() -> bool {
    static HAVE_SH: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let have = *HAVE_SH.get_or_init(|| {
        std::process::Command::new("sh").arg("-c").arg("exit 0").status().is_ok_and(|status| status.success())
    });
    if !have {
        eprintln!("sh not available; skipping");
    }
    !have
}

/// A project with a single `jigfile`.
pub fn project(source: &str) -> Fixture {
    Fixture::new(&[("jigfile", source)])
}

/// The diagnostics of a failed (or warned-about) load.
pub struct Problems {
    pub sources: SourceMap,
    pub diagnostics: Vec<Diagnostic>,
}

/// One diagnostic, with its labels resolved to the text they point at.
#[derive(Debug)]
pub struct Problem {
    pub message: String,
    pub severity: Severity,
    /// (labelled source text, label message), primary first.
    pub labels: Vec<(String, String)>,
    /// 1-based line of each label.
    pub lines: Vec<usize>,
    pub help: Option<String>,
    pub notes: Vec<String>,
}

impl Problem {
    /// The source text under the primary label.
    pub fn primary(&self) -> &str {
        &self.labels.first().expect("the diagnostic has a label").0
    }

    pub fn label_texts(&self) -> Vec<&str> {
        self.labels.iter().map(|(text, _)| text.as_str()).collect()
    }

    pub fn help(&self) -> &str {
        self.help.as_deref().unwrap_or("")
    }
}

pub fn render(sources: &SourceMap, diagnostics: &[Diagnostic]) -> String {
    let mut out = String::new();
    for d in diagnostics {
        out.push_str(&format!("{:?}: {}\n", d.severity, d.message));
        for label in &d.labels {
            let file = sources.get(label.span.file);
            let (line, column) = file.line_col(label.span.start as usize);
            out.push_str(&format!(
                "    {}:{line}:{column} `{}`: {}\n",
                file.path().display(),
                sources.text(label.span),
                label.message
            ));
        }
        if let Some(help) = &d.help {
            out.push_str(&format!("    help: {help}\n"));
        }
        for note in &d.notes {
            out.push_str(&format!("    note: {note}\n"));
        }
    }
    out
}

impl Problems {
    pub fn of(project: &Project) -> Problems {
        Problems { sources: project.sources().clone(), diagnostics: project.warnings().to_vec() }
    }

    fn resolve(&self, d: &Diagnostic) -> Problem {
        Problem {
            message: d.message.clone(),
            severity: d.severity,
            labels: d.labels.iter().map(|l| (self.sources.text(l.span).to_string(), l.message.clone())).collect(),
            lines: d.labels.iter().map(|l| self.sources.get(l.span.file).line_col(l.span.start as usize).0).collect(),
            help: d.help.clone(),
            notes: d.notes.clone(),
        }
    }

    pub fn messages(&self) -> Vec<&str> {
        self.diagnostics.iter().map(|d| d.message.as_str()).collect()
    }

    pub fn errors(&self) -> Vec<&str> {
        self.diagnostics.iter().filter(|d| d.is_error()).map(|d| d.message.as_str()).collect()
    }

    pub fn rendered(&self) -> String {
        render(&self.sources, &self.diagnostics)
    }

    /// The diagnostic with exactly this message.
    pub fn get(&self, message: &str) -> Problem {
        match self.diagnostics.iter().find(|d| d.message == message) {
            Some(d) => self.resolve(d),
            None => panic!("no diagnostic `{message}` among:\n{}", self.rendered()),
        }
    }

    /// The only error.
    pub fn only(&self) -> Problem {
        let errors: Vec<&Diagnostic> = self.diagnostics.iter().filter(|d| d.is_error()).collect();
        assert_eq!(errors.len(), 1, "expected exactly one error:\n{}", self.rendered());
        self.resolve(errors[0])
    }
}

/// The single error a one-file project fails to load with.
pub fn only_error(source: &str) -> Problem {
    project(source).load_err().only()
}

/// An event sink that records everything.
#[derive(Default)]
pub struct Collect {
    pub events: Vec<RunEvent>,
    pub confirms: Vec<ConfirmRequest>,
    /// What to answer when asked to confirm.
    pub answer: bool,
}

impl EventSink for Collect {
    fn event(&mut self, event: RunEvent) {
        self.events.push(event);
    }

    fn confirm(&mut self, request: &ConfirmRequest) -> bool {
        self.confirms.push(request.clone());
        self.answer
    }
}

/// The outcome of one run.
pub struct Outcome {
    pub status: StepStatus,
    pub events: Vec<RunEvent>,
    pub confirms: Vec<ConfirmRequest>,
}

impl Outcome {
    fn output(&self, wanted: Stream) -> String {
        self.events
            .iter()
            .filter_map(|e| match e {
                RunEvent::Output { stream, data, .. } if *stream == wanted => Some(data.as_str()),
                _ => None,
            })
            .collect()
    }

    pub fn stdout(&self) -> String {
        self.output(Stream::Stdout)
    }

    pub fn stderr(&self) -> String {
        self.output(Stream::Stderr)
    }

    /// (recipe path joined with spaces, script) of every started step.
    pub fn steps(&self) -> Vec<(String, String)> {
        self.events
            .iter()
            .filter_map(|e| match e {
                RunEvent::StepStarted { recipe, script, .. } => Some((recipe.join(" "), script.clone())),
                _ => None,
            })
            .collect()
    }

    /// The recipes that ran, in order.
    pub fn order(&self) -> Vec<String> {
        self.steps().into_iter().map(|(recipe, _)| recipe).collect()
    }

    pub fn scripts(&self) -> Vec<String> {
        self.steps().into_iter().map(|(_, script)| script).collect()
    }

    /// For every started step, the variables its script was given: (name, value).
    pub fn values(&self) -> Vec<Vec<(String, String)>> {
        self.events
            .iter()
            .filter_map(|e| match e {
                RunEvent::StepStarted { values, .. } => {
                    Some(values.iter().map(|v| (v.name.clone(), v.value.clone())).collect())
                }
                _ => None,
            })
            .collect()
    }

    /// The variables that the script of step `index` was given, as
    /// `name=value` each.
    pub fn given(&self, index: usize) -> Vec<String> {
        self.values()[index].iter().map(|(name, value)| format!("{name}={value}")).collect()
    }

    /// The message of an `Error` status.
    pub fn error(&self) -> &str {
        match &self.status {
            StepStatus::Error { message } => message,
            other => panic!("expected an error, got {other:?}\nstdout: {}\nstderr: {}", self.stdout(), self.stderr()),
        }
    }

    #[track_caller]
    pub fn assert_success(&self) {
        assert_eq!(self.status, StepStatus::Success, "stdout: {}\nstderr: {}", self.stdout(), self.stderr());
    }

    /// Everything a frontend could show: every event and the final status.
    pub fn everything(&self) -> String {
        format!("{:?} {:?} {:?}", self.events, self.confirms, self.status)
    }
}

pub fn run_with(project: &Project, invocation: Invocation, options: &RunOptions, answer: bool) -> Outcome {
    let mut sink = Collect { answer, ..Collect::default() };
    let status = project.run(&invocation, options, &mut sink);
    // The contract of `Project::run`, checked on every run of every test.
    match sink.events.last() {
        Some(RunEvent::RunFinished { status: last, .. }) => {
            assert_eq!(*last, status, "RunFinished carries the returned status")
        }
        other => panic!("RunFinished must be the last event, got {other:?}"),
    }
    let finished = sink.events.iter().filter(|e| matches!(e, RunEvent::RunFinished { .. })).count();
    assert_eq!(finished, 1, "RunFinished is emitted exactly once");
    let mut open: Option<u32> = None;
    let mut next = 0;
    for event in &sink.events {
        match event {
            RunEvent::StepStarted { step, script, values, .. } => {
                assert_eq!(open, None, "steps do not overlap");
                assert_eq!(step.0, next, "steps are numbered in execution order");
                next += 1;
                open = Some(step.0);
                // The variables of a step are the ones its script refers to.
                let mut names = std::collections::HashSet::new();
                for variable in values {
                    assert!(variable.name.starts_with("__jig_"), "{}", variable.name);
                    assert!(names.insert(&variable.name), "`{}` is listed twice", variable.name);
                    // (As `${name}`, or as the name alone in arithmetic.)
                    assert!(script.contains(&variable.name), "`{}` is not in the script:\n{script}", variable.name);
                }
            }
            RunEvent::Output { step, .. } => assert_eq!(open, Some(step.0), "output belongs to the running step"),
            RunEvent::StepFinished { step, .. } => {
                assert_eq!(open, Some(step.0), "a step finishes after it starts");
                open = None;
            }
            RunEvent::RunFinished { .. } => assert_eq!(open, None, "every started step finishes"),
        }
    }
    Outcome { status, events: sink.events, confirms: sink.confirms }
}

/// Build an invocation from a space-separated recipe path.
pub fn invocation(recipe: &str) -> Invocation {
    Invocation::new(recipe.split_whitespace())
}

impl Fixture {
    /// Load and run `recipe` (a space-separated path) with no arguments.
    pub fn run(&self, recipe: &str) -> Outcome {
        self.run_invocation(invocation(recipe))
    }

    pub fn run_invocation(&self, invocation: Invocation) -> Outcome {
        run_with(&self.load(), invocation, &self.options(), true)
    }
}
