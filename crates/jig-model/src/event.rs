//! The event stream emitted while recipes run.
//!
//! The engine reports progress only through an [`EventSink`]. The CLI's sink
//! prints headers to stderr; the web server's sink forwards events to the
//! browser as JSON.

use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Identifies one executed recipe (a step) within a run. Steps are numbered
/// from zero in execution order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StepId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stream {
    Stdout,
    Stderr,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StepStatus {
    Success,
    /// The script exited with a non-zero code.
    Failed {
        code: i32,
    },
    /// The script was killed by a signal.
    Signaled {
        signal: i32,
    },
    /// The run was cancelled through its [`CancelToken`].
    Cancelled,
    /// The step could not run: bad arguments, failed evaluation, spawn failure.
    Error {
        message: String,
    },
}

impl StepStatus {
    pub fn is_success(&self) -> bool {
        matches!(self, StepStatus::Success)
    }

    /// The exit code jig itself should exit with.
    pub fn exit_code(&self) -> i32 {
        match self {
            StepStatus::Success => 0,
            StepStatus::Failed { code } => *code,
            StepStatus::Signaled { signal } => 128 + signal,
            StepStatus::Cancelled => 130,
            StepStatus::Error { .. } => 1,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunEvent {
    /// A recipe is about to run. `script` is the fully rendered body (empty
    /// for a recipe without a body); it never contains secret values.
    ///
    /// Interpolated values are not part of the script text: the script
    /// reads each from an environment variable, and `values` lists those
    /// variables in order of first use so the script can be shown with what
    /// it will see.
    StepStarted {
        step: StepId,
        recipe: Vec<String>,
        script: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        values: Vec<ScriptValue>,
    },
    /// Captured output. Only emitted when the engine captures stdio.
    Output {
        step: StepId,
        stream: Stream,
        data: String,
    },
    StepFinished {
        step: StepId,
        status: StepStatus,
        duration_ms: u64,
    },
    /// Always the last event of a run, emitted exactly once, including when
    /// the run fails before any step starts.
    RunFinished {
        status: StepStatus,
        duration_ms: u64,
    },
}

/// An environment variable that carries an interpolated value to a script.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptValue {
    /// The variable's name, e.g. `__jig_version`.
    pub name: String,
    /// Its value, exactly as the script receives it.
    pub value: String,
}

/// A recipe marked `[confirm]` is about to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmRequest {
    pub recipe: Vec<String>,
    /// The evaluated prompt, e.g. "Deploy v1.2 to prod?".
    pub message: String,
}

/// Receives progress from the engine.
pub trait EventSink: Send {
    fn event(&mut self, event: RunEvent);

    /// Asked before a `[confirm]` recipe (and its dependencies) run. Return
    /// true to proceed. The default declines.
    fn confirm(&mut self, _request: &ConfirmRequest) -> bool {
        false
    }
}

/// A sink that discards events and declines confirmations.
#[derive(Clone, Copy, Debug, Default)]
pub struct NullSink;

impl EventSink for NullSink {
    fn event(&mut self, _event: RunEvent) {}
}

/// A shared flag for cancelling a run from another thread.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_json_shape() {
        let e = RunEvent::StepFinished { step: StepId(2), status: StepStatus::Failed { code: 3 }, duration_ms: 12 };
        assert_eq!(
            serde_json::to_string(&e).unwrap(),
            r#"{"type":"step_finished","step":2,"status":{"kind":"failed","code":3},"duration_ms":12}"#
        );
        let o = RunEvent::Output { step: StepId(0), stream: Stream::Stderr, data: "hi\n".into() };
        assert_eq!(serde_json::to_string(&o).unwrap(), r#"{"type":"output","step":0,"stream":"stderr","data":"hi\n"}"#);
        let back: RunEvent = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
        assert_eq!(back, e);
    }

    #[test]
    fn cancel_token_is_shared() {
        let a = CancelToken::new();
        let b = a.clone();
        assert!(!b.is_cancelled());
        a.cancel();
        assert!(b.is_cancelled());
        assert_eq!(StepStatus::Signaled { signal: 9 }.exit_code(), 137);
    }
}
