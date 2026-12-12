//! Adapts the engine to the web server's `Backend` trait.

use jig_engine::{Project, RunOptions, StdioMode};
use jig_model::{CancelToken, EventSink, Invocation, RunEvent, Schema, StepStatus};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

/// Modification time and size of each source file of a loaded project.
type Stamp = Vec<(PathBuf, Option<(SystemTime, u64)>)>;

pub struct EngineBackend {
    jigfile: PathBuf,
    invocation_dir: PathBuf,
    /// The last successful load. Failed loads are never cached, so a fix on
    /// disk is picked up on the next request.
    loaded: Mutex<Option<(Stamp, Arc<Project>)>>,
}

impl EngineBackend {
    /// `project` is the already-loaded project, or `None` when the jigfile
    /// is currently broken.
    pub fn new(jigfile: PathBuf, invocation_dir: PathBuf, project: Option<Arc<Project>>) -> Self {
        let loaded = project.map(|project| (stamp(source_paths(&project)), project));
        EngineBackend { jigfile, invocation_dir, loaded: Mutex::new(loaded) }
    }

    /// The project as it is on disk now, reloading when any source changed.
    fn project(&self) -> Result<Arc<Project>, String> {
        let mut loaded = self.loaded.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((old, project)) = loaded.as_ref()
            && *old == stamp(old.iter().map(|(path, _)| path.clone()).collect())
        {
            return Ok(project.clone());
        }
        match Project::load(&self.jigfile) {
            Ok(project) => {
                let project = Arc::new(project);
                *loaded = Some((stamp(source_paths(&project)), project.clone()));
                Ok(project)
            }
            Err(e) => {
                *loaded = None;
                Err(jig_cli::render_diagnostics(&e.sources, &e.diagnostics, &jig_cli::Context::plain(100)))
            }
        }
    }

    fn options(&self, cancel: CancelToken) -> RunOptions {
        RunOptions { invocation_dir: self.invocation_dir.clone(), stdio: StdioMode::Capture, dry_run: false, cancel }
    }
}

fn source_paths(project: &Project) -> Vec<PathBuf> {
    project.sources().files().map(|(_, file)| file.path().to_path_buf()).collect()
}

fn stamp(paths: Vec<PathBuf>) -> Stamp {
    paths
        .into_iter()
        .map(|path| {
            let meta = std::fs::metadata(&path).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
            (path, meta)
        })
        .collect()
}

impl jig_server::Backend for EngineBackend {
    fn schema(&self) -> Result<Schema, String> {
        Ok(self.project()?.schema().clone())
    }

    fn watch_paths(&self) -> Vec<PathBuf> {
        match self.project() {
            Ok(project) => source_paths(&project),
            Err(_) => vec![self.jigfile.clone()],
        }
    }

    fn choices(&self, recipe: &[String], param: &str, cancel: CancelToken) -> Result<Vec<String>, String> {
        self.project()?.choices(recipe, param, &self.options(cancel))
    }

    fn check(&self, invocation: &Invocation) -> Vec<(String, String)> {
        let Ok(project) = self.project() else { return Vec::new() };
        let problems = project.check_arguments(invocation, &self.options(CancelToken::new()));
        problems
            .into_iter()
            .map(|p| match p.help {
                Some(help) => (p.param, format!("{}; {help}", p.message)),
                None => (p.param, p.message),
            })
            .collect()
    }

    fn run(&self, invocation: &Invocation, sink: &mut dyn EventSink, cancel: CancelToken) -> StepStatus {
        match self.project() {
            Ok(project) => project.run(invocation, &self.options(cancel), sink),
            Err(message) => {
                let status = StepStatus::Error { message };
                sink.event(RunEvent::RunFinished { status: status.clone(), duration_ms: 0 });
                status
            }
        }
    }
}
