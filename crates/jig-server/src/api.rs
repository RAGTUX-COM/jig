//! JSON API handlers and the router.

use crate::runs::{RunSink, Scrubber, TooManyRuns};
use crate::validate::{Invalid, validate};
use crate::{AppState, assets, command, security};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use jig_model::{CancelToken, Invocation, StepStatus, Type};
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

pub(crate) fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({ "error": message.into() }))).into_response()
}

/// Run blocking backend work off the async workers.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, Response> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "internal error while talking to the engine"))
}

pub(crate) fn router(state: Arc<AppState>) -> Router {
    let api = Router::new()
        .route("/schema", get(get_schema))
        .route("/choices", get(get_choices))
        .route("/runs", get(list_runs).post(start_run))
        .route("/runs/{id}/events", get(run_events))
        .route("/runs/{id}/cancel", post(cancel_run))
        .route("/events", get(watch_events))
        .fallback(|| async { error(StatusCode::NOT_FOUND, "no such endpoint") })
        .layer(from_fn_with_state(state.clone(), security::require_token));
    Router::new()
        .route("/", get(assets::index))
        .route("/app.js", get(assets::script))
        .route("/app.css", get(assets::style))
        .route("/favicon.svg", get(assets::favicon))
        .nest("/api", api)
        .fallback(|| async { (StatusCode::NOT_FOUND, "not found\n") })
        .layer(from_fn_with_state(state.clone(), security::check_host_origin))
        .layer(axum::middleware::from_fn(security::security_headers))
        .with_state(state)
}

async fn get_schema(State(state): State<Arc<AppState>>) -> Response {
    let backend = state.backend.clone();
    match blocking(move || backend.schema()).await {
        Ok(Ok(schema)) => Json(schema).into_response(),
        Ok(Err(e)) => error(StatusCode::SERVICE_UNAVAILABLE, e),
        Err(resp) => resp,
    }
}

#[derive(Deserialize)]
struct ChoicesQuery {
    recipe: String,
    param: String,
}

async fn get_choices(
    State(state): State<Arc<AppState>>,
    query: Result<Query<ChoicesQuery>, QueryRejection>,
) -> Response {
    let Ok(Query(q)) = query else {
        return error(StatusCode::BAD_REQUEST, "expected `recipe` and `param` query parameters");
    };
    let path: Vec<String> = q.recipe.split('/').filter(|s| !s.is_empty()).map(String::from).collect();
    let backend = state.backend.clone();
    let lookup = move || {
        let schema = backend.schema()?;
        let recipe = schema.recipe(&path).ok_or_else(|| format!("unknown recipe `{}`", path.join(" ")))?;
        match recipe.param(&q.param).map(|p| p.ty.item()) {
            Some(Type::Choices { .. }) => Ok((recipe.path.clone(), q.param)),
            Some(_) => Err(format!("parameter `{}` does not take `choices`", q.param)),
            None => Err(format!("unknown parameter `{}`", q.param)),
        }
    };
    let (path, param) = match blocking(lookup).await {
        Ok(Ok(found)) => found,
        Ok(Err(e)) => return error(StatusCode::NOT_FOUND, e),
        Err(resp) => return resp,
    };
    // A slot is held until the backend returns, so lookups that ignore
    // cancellation cannot pile up threads and processes without bound.
    let Ok(slot) = state.lookup_slots.clone().try_acquire_owned() else {
        return error(StatusCode::TOO_MANY_REQUESTS, "too many value lookups in progress");
    };
    // Cancelled when this handler ends for any reason: success, timeout,
    // the client going away (the future is dropped), or shutdown.
    let lookup = Lookup::start(&state);
    let backend = state.backend.clone();
    let cancel = lookup.cancel.clone();
    let task = blocking(move || {
        let _slot = slot;
        backend.choices(&path, &param, cancel)
    });
    match tokio::time::timeout(state.limits.choices_timeout, task).await {
        Ok(Ok(Ok(values))) => Json(json!({ "values": values })).into_response(),
        Ok(Ok(Err(e))) => error(StatusCode::BAD_GATEWAY, e),
        Ok(Err(resp)) => resp,
        Err(_) => error(StatusCode::GATEWAY_TIMEOUT, "listing the choices took too long"),
    }
}

/// A registered `choices` lookup: cancelled on drop and at shutdown.
struct Lookup {
    state: Arc<AppState>,
    id: u64,
    cancel: CancelToken,
}

impl Lookup {
    fn start(state: &Arc<AppState>) -> Lookup {
        let cancel = CancelToken::new();
        let id = {
            let mut guard = state.lookups.lock().unwrap_or_else(|e| e.into_inner());
            let (next, active) = &mut *guard;
            *next += 1;
            active.insert(*next, cancel.clone());
            *next
        };
        if state.is_shutting_down() {
            cancel.cancel();
        }
        Lookup { state: state.clone(), id, cancel }
    }
}

impl Drop for Lookup {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.state.lookups.lock().unwrap_or_else(|e| e.into_inner()).1.remove(&self.id);
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunRequest {
    recipe: Vec<String>,
    #[serde(default)]
    args: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    confirmed: bool,
}

async fn start_run(State(state): State<Arc<AppState>>, body: Result<Json<RunRequest>, JsonRejection>) -> Response {
    let req = match body {
        Ok(Json(req)) => req,
        Err(e) => return error(StatusCode::BAD_REQUEST, format!("invalid request: {}", e.body_text())),
    };
    let backend = state.backend.clone();
    let checked = blocking(move || {
        let schema = backend.schema()?;
        Ok::<_, String>(match validate(&schema, &req.recipe, &req.args) {
            Ok((recipe, values)) => {
                let problems = backend.check(&Invocation { recipe: recipe.path.clone(), args: values.clone() });
                if !problems.is_empty() {
                    return Ok(Err(Invalid::Fields(problems.into_iter().collect())));
                }
                let secrets: Vec<String> = values
                    .iter()
                    .filter(|(k, _)| recipe.param(k).is_some_and(|p| p.ty.is_secret()))
                    .flat_map(|(_, v)| match v {
                        jig_model::Value::List(items) => items.iter().map(|i| i.to_string()).collect(),
                        other => vec![other.to_string()],
                    })
                    .filter(|s| !s.is_empty())
                    .collect();
                Ok((
                    recipe.path.clone(),
                    command::command_line(recipe, &values),
                    command::redact_args(recipe, &values),
                    values,
                    secrets,
                ))
            }
            Err(invalid) => Err(invalid),
        })
    })
    .await;
    let (path, cmd, redacted, values, secrets) = match checked {
        Err(resp) => return resp,
        Ok(Err(e)) => return error(StatusCode::SERVICE_UNAVAILABLE, format!("the jigfile could not be loaded:\n{e}")),
        Ok(Ok(Err(Invalid::UnknownRecipe(msg)))) => return error(StatusCode::NOT_FOUND, msg),
        Ok(Ok(Err(Invalid::Fields(fields)))) => {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid arguments", "fields": fields })))
                .into_response();
        }
        Ok(Ok(Ok(ok))) => ok,
    };
    let run = match state.runs.create(path.clone(), redacted, cmd, &state.limits) {
        Ok(run) => run,
        Err(TooManyRuns) => return error(StatusCode::TOO_MANY_REQUESTS, "too many runs in progress"),
    };
    let invocation = Invocation { recipe: path, args: values };
    let backend = state.backend.clone();
    let sink_run = run.clone();
    let confirmed = req.confirmed;
    let task = tokio::task::spawn_blocking(move || {
        let cancel = sink_run.cancel.clone();
        let mut sink = RunSink { run: sink_run, confirmed, scrubber: Scrubber::new(secrets) };
        backend.run(&invocation, &mut sink, cancel)
    });
    let finished_run = run.clone();
    tokio::spawn(async move {
        let status = match task.await {
            Ok(status) => status,
            Err(_) => StepStatus::Error { message: "the run stopped unexpectedly".into() },
        };
        finished_run.finish(status);
    });
    (StatusCode::CREATED, Json(json!({ "id": run.id.to_string() }))).into_response()
}

async fn list_runs(State(state): State<Arc<AppState>>) -> Response {
    let runs: Vec<_> = state.runs.list().iter().map(|r| r.summary()).collect();
    Json(json!({ "runs": runs })).into_response()
}

#[derive(Deserialize)]
struct EventsQuery {
    from: Option<u64>,
}

fn event_stream_response(body: Body) -> Response {
    let mut resp = Response::new(body);
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream; charset=utf-8"));
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    resp
}

async fn run_events(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    query: Result<Query<EventsQuery>, QueryRejection>,
    headers: HeaderMap,
) -> Response {
    let Some(run) = state.runs.get(&id) else {
        return error(StatusCode::NOT_FOUND, format!("no run with id `{id}`"));
    };
    let Ok(Query(query)) = query else {
        return error(StatusCode::BAD_REQUEST, "`from` must be a non-negative integer");
    };
    // `Last-Event-ID` names the last event received; `from` the first wanted.
    let last = headers.get("last-event-id").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u64>().ok());
    let from = query.from.or(last.map(|l| l.saturating_add(1))).unwrap_or(0);
    event_stream_response(Body::from_stream(run.stream(from, state.limits.keepalive)))
}

async fn cancel_run(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let Some(run) = state.runs.get(&id) else {
        return error(StatusCode::NOT_FOUND, format!("no run with id `{id}`"));
    };
    let running = !run.is_finished();
    run.cancel.cancel();
    (StatusCode::ACCEPTED, Json(json!({ "cancelled": running }))).into_response()
}

type Snapshot = Vec<(PathBuf, Option<(SystemTime, u64)>)>;

async fn snapshot(state: &AppState) -> Snapshot {
    let backend = state.backend.clone();
    blocking(move || {
        backend
            .watch_paths()
            .into_iter()
            .map(|p| {
                let meta = std::fs::metadata(&p).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
                (p, meta)
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}

/// Emits `schema_changed` whenever a watched file appears, disappears or
/// changes size or modification time.
async fn watch_events(State(state): State<Arc<AppState>>) -> Response {
    struct Watch {
        state: Arc<AppState>,
        last: Option<Snapshot>,
        shutdown: tokio::sync::watch::Receiver<bool>,
        idle: std::time::Duration,
    }
    let shutdown = state.shutdown.subscribe();
    let init = Watch { state, last: None, shutdown, idle: Default::default() };
    let stream = futures_util::stream::unfold(init, |mut w| async move {
        if *w.shutdown.borrow() {
            return None;
        }
        let Some(last) = &w.last else {
            w.last = Some(snapshot(&w.state).await);
            return Some((Ok::<_, Infallible>(Bytes::from_static(b"data: {\"type\":\"connected\"}\n\n")), w));
        };
        let mut last = last.clone();
        loop {
            let poll = w.state.limits.poll_interval;
            tokio::select! {
                _ = tokio::time::sleep(poll) => {}
                _ = w.shutdown.changed() => return None,
            }
            let now = snapshot(&w.state).await;
            if now != last {
                w.last = Some(now);
                w.idle = Default::default();
                return Some((Ok(Bytes::from_static(b"data: {\"type\":\"schema_changed\"}\n\n")), w));
            }
            last = now;
            w.idle += poll;
            if w.idle >= w.state.limits.keepalive {
                w.idle = Default::default();
                return Some((Ok(Bytes::from_static(b": keepalive\n\n")), w));
            }
        }
    });
    event_stream_response(Body::from_stream(stream))
}
