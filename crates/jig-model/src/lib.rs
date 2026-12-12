//! Shared data model for jig.
//!
//! This crate is the contract between the other crates and contains no I/O:
//!
//! - [`span`]: source files, spans and line/column lookup
//! - [`diag`]: diagnostics with labelled spans
//! - [`ast`]: the syntax tree produced by `jig-syntax`
//! - [`value`] and [`types`]: runtime values, parameter types and validation
//! - [`schema`]: the resolved, serialisable command tree every frontend renders
//! - [`invoke`]: a request to run one recipe with arguments
//! - [`event`]: the event stream emitted while recipes run
//!
//! See `docs/DESIGN.md` for the language and architecture reference.

pub mod ast;
pub mod diag;
pub mod event;
pub mod invoke;
pub mod schema;
pub mod span;
pub mod types;
pub mod value;

pub use diag::{Diagnostic, Label, Severity};
pub use event::{CancelToken, ConfirmRequest, EventSink, NullSink, RunEvent, ScriptValue, StepId, StepStatus, Stream};
pub use invoke::Invocation;
pub use schema::Schema;
pub use span::{FileId, SourceFile, SourceMap, Span, Spanned};
pub use types::{PathKind, Type};
pub use value::Value;
