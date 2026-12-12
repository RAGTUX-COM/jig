//! Web UI and JSON API for jig (`jig --ui`).
//!
//! The server only sees the [`Schema`] and talks to the engine through the
//! [`Backend`] trait, which the `jig` binary implements. [`serve`] is
//! blocking and owns its own async runtime.
//!
//! # Security model
//!
//! The server executes commands, so it binds `127.0.0.1` only, checks the
//! `Host` and `Origin` headers of every request, requires a random
//! per-process bearer token on every `/api/*` call, and accepts only
//! recipes that exist in the schema (arguments travel as an
//! [`Invocation`], never as a command string). Secret values supplied in a
//! request are never returned by the API (history and commands show them
//! redacted) and are scrubbed from recipe output on a best-effort basis; a
//! script that prints a secret it obtained elsewhere (for instance from a
//! parameter's default, which the server never sees) is not covered. The
//! token reaches the browser through a private file rather than a command
//! line, and connections are capped and must send their headers promptly.
//! See `security.rs` and `launch.rs` for the details.
//!
//! # API
//!
//! | Route | |
//! |---|---|
//! | `GET /api/schema` | The [`Schema`], or `{ "error" }` with status 503 when the jigfile is broken |
//! | `GET /api/choices?recipe=db/migrate&param=branch` | `{ "values": [...] }` |
//! | `POST /api/runs` | `{ "recipe": [...], "args": {...}, "confirmed": bool }` → `{ "id" }`; 400 with `{ "error", "fields": { name: message } }` |
//! | `GET /api/runs` | `{ "runs": [...] }`, newest first, secrets redacted |
//! | `GET /api/runs/{id}/events` | Server-sent events, replayed from `?from=N` / `Last-Event-ID`, ending after `run_finished` |
//! | `POST /api/runs/{id}/cancel` | `{ "cancelled": bool }` |
//! | `GET /api/events` | Server-sent events: `connected`, then `schema_changed` when a watched file changes |
//!
//! Run streams carry [`RunEvent`](jig_model::RunEvent) JSON plus two notes
//! of the server's own: `{"type":"confirm","message","answer"}` when the
//! engine asked for confirmation, and `{"type":"output_truncated",
//! "dropped_bytes"}` when older output was dropped to respect the per-run cap.

mod api;
mod assets;
mod command;
mod launch;
mod runs;
mod security;
mod validate;

#[cfg(test)]
mod tests;

use jig_model::{CancelToken, EventSink, Invocation, Schema, StepStatus};
use runs::{Limits, RunTable};
use std::collections::HashMap;
use std::future::Future;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use security::generate_token;

/// The engine, as seen by the server. Implemented by the `jig` binary.
///
/// Every method may block; the server calls them on blocking threads.
pub trait Backend: Send + Sync + 'static {
    /// Current schema (re-read from disk when files changed). Err is a
    /// plain-text description of why the jigfile failed to load.
    fn schema(&self) -> Result<Schema, String>;
    /// Files to watch for changes (the jigfile and its modules).
    fn watch_paths(&self) -> Vec<PathBuf>;
    /// Allowed values of a `choices(...)` parameter. Should stop promptly
    /// (with any error) once `cancel` is cancelled: the server cancels a
    /// lookup that times out, whose client went away, or that is still
    /// running at shutdown.
    fn choices(&self, recipe: &[String], param: &str, cancel: CancelToken) -> Result<Vec<String>, String>;
    /// Problems with the supplied arguments that only the engine can detect
    /// (a missing path, a value outside a `choices(...)` set), as
    /// `(parameter, message)` pairs. Reported to the form as field errors
    /// before anything runs. The default finds none.
    fn check(&self, _invocation: &Invocation) -> Vec<(String, String)> {
        Vec::new()
    }
    /// Run to completion, blocking. Output arrives as `RunEvent::Output`
    /// through the sink; `RunFinished` is always the last event.
    fn run(&self, invocation: &Invocation, sink: &mut dyn EventSink, cancel: CancelToken) -> StepStatus;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServeOptions {
    /// Port on 127.0.0.1; 0 picks a free port.
    pub port: u16,
    /// Open the UI in the default browser once listening.
    pub open: bool,
}

pub(crate) struct AppState {
    backend: Arc<dyn Backend>,
    token: String,
    /// The `Host` header values this server answers to.
    allowed_hosts: Vec<String>,
    runs: RunTable,
    limits: Limits,
    shutdown: tokio::sync::watch::Sender<bool>,
    /// Set once a request has presented the token (the browser got it).
    authenticated: tokio::sync::watch::Sender<bool>,
    /// `choices(...)` lookups in flight, cancelled at shutdown.
    lookups: Mutex<(u64, HashMap<u64, CancelToken>)>,
    lookup_slots: Arc<tokio::sync::Semaphore>,
}

impl AppState {
    fn new(backend: Arc<dyn Backend>, port: u16, token: String, limits: Limits) -> Arc<Self> {
        let mut allowed_hosts = vec![format!("127.0.0.1:{port}"), format!("localhost:{port}")];
        if port == 80 {
            // Browsers leave the default port out of `Host`.
            allowed_hosts.extend(["127.0.0.1".to_string(), "localhost".to_string()]);
        }
        Arc::new(AppState {
            backend,
            token,
            allowed_hosts,
            runs: RunTable::default(),
            limits,
            shutdown: tokio::sync::watch::Sender::new(false),
            authenticated: tokio::sync::watch::Sender::new(false),
            lookups: Mutex::new((0, HashMap::new())),
            lookup_slots: Arc::new(tokio::sync::Semaphore::new(limits.max_choices)),
        })
    }

    fn is_shutting_down(&self) -> bool {
        *self.shutdown.borrow()
    }

    /// End the streams, cancel every run and every `choices` lookup.
    fn begin_shutdown(&self) {
        self.shutdown.send_replace(true);
        self.runs.cancel_all();
        for cancel in self.lookups.lock().unwrap_or_else(|e| e.into_inner()).1.values() {
            cancel.cancel();
        }
    }
}

/// The application as an [`axum::Router`], for driving it in-process
/// (tests, embedding) without binding a socket.
///
/// `port` is the port the server is reachable on: requests must carry
/// `Host: 127.0.0.1:<port>` or `Host: localhost:<port>`. `token` is the
/// bearer token API calls must present (see [`generate_token`]). Must be
/// used from within a Tokio runtime.
pub fn router(backend: Arc<dyn Backend>, port: u16, token: &str) -> axum::Router {
    api::router(AppState::new(backend, port, token.to_string(), Limits::default()))
}

/// Serve the UI until Ctrl-C, SIGTERM, SIGHUP (terminal closed) or
/// SIGQUIT.
///
/// Binds `127.0.0.1:<port>` and prints the URL (which carries the access
/// token) to stderr. With `open`, the browser is pointed at a private
/// redirect file rather than given the URL on its command line (see
/// `launch.rs`). On shutdown, running recipes and `choices` lookups are
/// cancelled. Blocking; creates its own runtime.
pub fn serve(backend: Arc<dyn Backend>, options: ServeOptions) -> std::io::Result<()> {
    let runtime =
        tokio::runtime::Builder::new_multi_thread().worker_threads(2).thread_name("jig-server").enable_all().build()?;
    let token = generate_token()?;
    let on_ready = move |url: &str, authenticated: tokio::sync::watch::Receiver<bool>| {
        say(&format!("jig: serving the web UI at {url}"));
        say("jig: press Ctrl-C to stop");
        if options.open { launch::open_browser(url, authenticated) } else { None }
    };
    let result =
        runtime.block_on(run_server(backend, options.port, token, Limits::default(), shutdown_signal(), on_ready));
    // Give cancelled recipes a moment to wind down.
    runtime.shutdown_timeout(Duration::from_secs(5));
    result
}

/// Print to stderr, ignoring failure: after SIGHUP the terminal may be gone,
/// and `eprintln!` would panic.
fn say(line: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "{line}");
}

/// Resolves on Ctrl-C, SIGTERM, SIGHUP or SIGQUIT. A signal whose handler
/// cannot be installed is ignored (the process can still be killed).
async fn shutdown_signal() {
    let ctrl_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let others = async {
        use tokio::signal::unix::{SignalKind, signal};
        let wait = |kind: SignalKind| async move {
            match signal(kind) {
                Ok(mut s) => {
                    s.recv().await;
                }
                Err(_) => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            _ = wait(SignalKind::terminate()) => {}
            _ = wait(SignalKind::hangup()) => {}
            _ = wait(SignalKind::quit()) => {}
        }
    };
    #[cfg(not(unix))]
    let others = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = others => {}
    }
    say("\njig: stopping the web UI");
}

/// Bind, call `on_ready` with the URL, and serve until `shutdown` resolves.
/// Then cancel all runs and lookups and wait (briefly) for open
/// connections to finish. Whatever `on_ready` returns is dropped last.
pub(crate) async fn run_server<G>(
    backend: Arc<dyn Backend>,
    port: u16,
    token: String,
    limits: Limits,
    shutdown: impl Future<Output = ()> + Send + 'static,
    on_ready: impl FnOnce(&str, tokio::sync::watch::Receiver<bool>) -> G,
) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await?;
    let addr = listener.local_addr()?;
    let url = format!("http://{addr}/#token={token}");
    let state = AppState::new(backend, addr.port(), token, limits);
    let app = api::router(state.clone());
    let _keep = on_ready(&url, state.authenticated.subscribe());

    let signalled = state.clone();
    tokio::spawn(async move {
        shutdown.await;
        signalled.begin_shutdown();
    });
    let mut stopping = state.shutdown.subscribe();
    let deadline = async {
        stopped(&mut stopping).await;
        tokio::time::sleep(Duration::from_secs(3)).await;
    };
    tokio::select! {
        _ = serve_connections(listener, app, &limits, state.shutdown.subscribe()) => {}
        _ = deadline => {}
    }
    Ok(())
}

/// Resolves once shutdown has begun.
async fn stopped(rx: &mut tokio::sync::watch::Receiver<bool>) {
    let _ = rx.wait_for(|stop| *stop).await;
}

/// The accept loop. At most `max_connections` connections are open at once
/// (further ones wait in the listen backlog), and each must send a
/// request's headers within `header_timeout`, which also closes idle
/// keep-alive connections. Once a request has been read its response may
/// stream for as long as it likes. Returns after shutdown, once every
/// connection has finished.
async fn serve_connections(
    listener: tokio::net::TcpListener,
    app: axum::Router,
    limits: &Limits,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    use hyper_util::rt::{TokioIo, TokioTimer};
    let slots = Arc::new(tokio::sync::Semaphore::new(limits.max_connections));
    let mut http = hyper::server::conn::http1::Builder::new();
    http.timer(TokioTimer::new()).header_read_timeout(limits.header_timeout);
    loop {
        let permit = tokio::select! {
            p = slots.clone().acquire_owned() => match p { Ok(p) => p, Err(_) => break },
            _ = stopped(&mut shutdown) => break,
        };
        let stream = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => stream,
                Err(_) => {
                    // Out of file descriptors and the like: back off.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            },
            _ = stopped(&mut shutdown) => break,
        };
        let service = hyper_util::service::TowerToHyperService::new(app.clone());
        let conn = http.serve_connection(TokioIo::new(stream), service);
        let mut stop = shutdown.clone();
        tokio::spawn(async move {
            let _permit = permit;
            tokio::pin!(conn);
            tokio::select! {
                _ = conn.as_mut() => {}
                _ = stopped(&mut stop) => {
                    conn.as_mut().graceful_shutdown();
                    let _ = conn.await;
                }
            }
        });
    }
    drop(listener);
    // Every permit back means every connection has finished.
    let _ = slots.acquire_many(limits.max_connections as u32).await;
}
