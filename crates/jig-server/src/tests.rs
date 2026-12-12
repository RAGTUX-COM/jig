//! Router tests against a fake backend, driven in-process with
//! `tower::ServiceExt::oneshot`, plus one test over a real socket.

use super::*;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use futures_util::StreamExt;
use jig_model::event::{StepId, Stream};
use jig_model::schema::{DefaultSchema, ModuleSchema, ParamKind, ParamSchema, RecipeSchema, SourceLocation};
use jig_model::{RunEvent, Type, Value};
use serde_json::{Value as Json, json};
use std::io::{Read, Write};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use tower::ServiceExt;

const PORT: u16 = 4321;
const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const SECRET: &str = "hunter2-very-secret";

fn param(name: &str, positional: bool, ty: Type, required: bool) -> ParamSchema {
    ParamSchema {
        name: name.into(),
        kind: if positional { ParamKind::Positional } else { ParamKind::Option { short: None } },
        ty,
        required,
        default: None,
        doc: None,
        negatable: false,
        env_name: name.replace('-', "_"),
    }
}

fn recipe(path: &[&str], params: Vec<ParamSchema>, confirm: bool) -> RecipeSchema {
    RecipeSchema {
        name: path.last().unwrap().to_string(),
        path: path.iter().map(|s| s.to_string()).collect(),
        doc: Some("A recipe".into()),
        group: None,
        private: false,
        aliases: vec![],
        hidden_aliases: Vec::new(),
        params,
        examples: vec![],
        dependencies: vec![],
        confirm,
        source: SourceLocation { file: "jigfile".into(), line: 1 },
    }
}

fn module(name: &str, path: &[&str], recipes: Vec<RecipeSchema>, modules: Vec<ModuleSchema>) -> ModuleSchema {
    ModuleSchema {
        name: name.into(),
        path: path.iter().map(|s| s.to_string()).collect(),
        doc: None,
        group: None,
        private: false,
        source: "jigfile".into(),
        default_recipe: None,
        recipes,
        modules,
    }
}

fn schema() -> Schema {
    let mut target = param("target", true, Type::String, false);
    target.default = Some(DefaultSchema { source: "\"latest\"".into(), value: Some("latest".into()), env: None });
    let db = module(
        "db",
        &["db"],
        vec![recipe(
            &["db", "migrate"],
            vec![
                target,
                param("branch", false, Type::Choices { source: "`git branch`".into() }, false),
                param("slow-branch", false, Type::Choices { source: "`sleep 40`".into() }, false),
            ],
            false,
        )],
        vec![],
    );
    let envs = Type::Enum { values: vec!["dev".into(), "prod".into()] };
    Schema {
        jigfile: "/project/jigfile".into(),
        root: module(
            "",
            &[],
            vec![
                recipe(
                    &["build"],
                    vec![
                        param("release", false, Type::Bool, false),
                        param("jobs", false, Type::Int { min: Some(1), max: Some(64) }, false),
                    ],
                    false,
                ),
                recipe(
                    &["deploy"],
                    vec![
                        param("env", true, envs, true),
                        param("token", false, Type::Secret, false),
                        param("tag", false, Type::List { item: Box::new(Type::String) }, false),
                    ],
                    true,
                ),
                recipe(&["slow"], vec![], false),
                recipe(&["spam"], vec![], false),
            ],
            vec![db],
        ),
    }
}

struct Fake {
    schema: Mutex<Result<Schema, String>>,
    paths: Mutex<Vec<PathBuf>>,
    invocations: Mutex<Vec<Invocation>>,
    lookups: AtomicUsize,
    lookups_cancelled: AtomicUsize,
}

impl Fake {
    fn new() -> Arc<Self> {
        Arc::new(Fake {
            schema: Mutex::new(Ok(schema())),
            paths: Mutex::new(vec![]),
            invocations: Mutex::new(vec![]),
            lookups: AtomicUsize::new(0),
            lookups_cancelled: AtomicUsize::new(0),
        })
    }

    /// Wait until `n` slow lookups have been started / cancelled.
    async fn wait_lookups(&self, started: usize, cancelled: usize) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while self.lookups.load(Ordering::SeqCst) < started || self.lookups_cancelled.load(Ordering::SeqCst) < cancelled
        {
            assert!(tokio::time::Instant::now() < deadline, "lookups: {:?}", self.counts());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn counts(&self) -> (usize, usize) {
        (self.lookups.load(Ordering::SeqCst), self.lookups_cancelled.load(Ordering::SeqCst))
    }
}

fn out(sink: &mut dyn EventSink, data: &str) {
    sink.event(RunEvent::Output { step: StepId(0), stream: Stream::Stdout, data: data.into() });
}

impl Backend for Fake {
    fn schema(&self) -> Result<Schema, String> {
        self.schema.lock().unwrap().clone()
    }

    fn watch_paths(&self) -> Vec<PathBuf> {
        self.paths.lock().unwrap().clone()
    }

    fn choices(&self, recipe: &[String], param: &str, cancel: CancelToken) -> Result<Vec<String>, String> {
        assert_eq!(recipe, ["db", "migrate"]);
        if param == "slow-branch" {
            // Like `sleep 40`, but stops when cancelled.
            self.lookups.fetch_add(1, Ordering::SeqCst);
            let end = std::time::Instant::now() + Duration::from_secs(20);
            while std::time::Instant::now() < end {
                if cancel.is_cancelled() {
                    self.lookups_cancelled.fetch_add(1, Ordering::SeqCst);
                    return Err("cancelled".into());
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            return Ok(vec!["late".into()]);
        }
        assert_eq!(param, "branch");
        if self.invocations.lock().unwrap().iter().any(|i| i.recipe == ["slow"]) {
            return Err("git: not a repository".into());
        }
        Ok(vec!["main".into(), "develop".into()])
    }

    fn run(&self, invocation: &Invocation, sink: &mut dyn EventSink, cancel: CancelToken) -> StepStatus {
        self.invocations.lock().unwrap().push(invocation.clone());
        let name = invocation.recipe.join("/");
        sink.event(RunEvent::StepStarted {
            step: StepId(0),
            recipe: invocation.recipe.clone(),
            script: String::new(),
            values: Vec::new(),
        });
        let status = match name.as_str() {
            "deploy" => {
                let request = jig_model::ConfirmRequest { recipe: invocation.recipe.clone(), message: "Sure?".into() };
                if sink.confirm(&request) {
                    // A careless script echoing its secret.
                    let token = invocation.args.get("token").map(|v| v.to_string()).unwrap_or_default();
                    out(sink, &format!("using token {token}\n"));
                    StepStatus::Success
                } else {
                    StepStatus::Error { message: "not confirmed".into() }
                }
            }
            "slow" => loop {
                if cancel.is_cancelled() {
                    break StepStatus::Cancelled;
                }
                out(sink, "tick\n");
                std::thread::sleep(Duration::from_millis(5));
            },
            "spam" => {
                for i in 0..50 {
                    out(sink, &format!("{i:03}{}\n", "x".repeat(96)));
                }
                StepStatus::Success
            }
            _ => {
                out(sink, "\x1b[32mhello\x1b[0m\n");
                out(sink, "world\n");
                StepStatus::Success
            }
        };
        sink.event(RunEvent::StepFinished { step: StepId(0), status: status.clone(), duration_ms: 1 });
        sink.event(RunEvent::RunFinished { status: status.clone(), duration_ms: 2 });
        status
    }
}

fn app_with(fake: Arc<Fake>, limits: Limits) -> Router {
    api::router(AppState::new(fake, PORT, TOKEN.into(), limits))
}

fn app(fake: Arc<Fake>) -> Router {
    app_with(fake, Limits::default())
}

fn req(method: &str, path: &str) -> axum::http::request::Builder {
    Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, format!("127.0.0.1:{PORT}"))
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
}

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, HeaderMap, Bytes) {
    let resp = app.clone().oneshot(request).await.unwrap();
    let (parts, body) = resp.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    (parts.status, parts.headers, bytes)
}

async fn get(app: &Router, path: &str) -> (StatusCode, HeaderMap, Bytes) {
    send(app, req("GET", path).body(Body::empty()).unwrap()).await
}

async fn get_json(app: &Router, path: &str) -> (StatusCode, Json) {
    let (status, _, body) = get(app, path).await;
    (status, serde_json::from_slice(&body).unwrap_or(Json::Null))
}

async fn post_json(app: &Router, path: &str, body: Json) -> (StatusCode, Json) {
    let request =
        req("POST", path).header(header::CONTENT_TYPE, "application/json").body(Body::from(body.to_string())).unwrap();
    let (status, _, body) = send(app, request).await;
    (status, serde_json::from_slice(&body).unwrap_or(Json::Null))
}

async fn start(app: &Router, body: Json) -> String {
    let (status, resp) = post_json(app, "/api/runs", body).await;
    assert_eq!(status, StatusCode::CREATED, "{resp}");
    resp["id"].as_str().unwrap().to_string()
}

/// Parse an SSE body into (id, json) pairs; notes without an id get `None`.
fn parse_sse(body: &[u8]) -> Vec<(Option<u64>, Json)> {
    let text = std::str::from_utf8(body).unwrap();
    text.split("\n\n")
        .filter(|block| block.lines().any(|l| l.starts_with("data: ")))
        .map(|block| {
            let mut id = None;
            let mut data = Json::Null;
            for line in block.lines() {
                if let Some(v) = line.strip_prefix("id: ") {
                    id = Some(v.parse().unwrap());
                } else if let Some(v) = line.strip_prefix("data: ") {
                    data = serde_json::from_str(v).unwrap();
                }
            }
            (id, data)
        })
        .collect()
}

async fn events(app: &Router, id: &str) -> Vec<(Option<u64>, Json)> {
    let (status, headers, body) = get(app, &format!("/api/runs/{id}/events")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "text/event-stream; charset=utf-8");
    parse_sse(&body)
}

fn assert_security_headers(headers: &HeaderMap) {
    assert_eq!(headers[header::CONTENT_SECURITY_POLICY], security::CSP);
    assert!(security::CSP.contains("script-src 'self'") && !security::CSP.contains("unsafe"));
    assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(headers[header::REFERRER_POLICY], "no-referrer");
    assert!(headers.keys().all(|k| !k.as_str().starts_with("access-control-")), "no CORS headers: {headers:?}");
}

#[tokio::test]
async fn serves_assets_with_security_headers() {
    let app = app(Fake::new());
    for (path, ty) in [
        ("/", "text/html; charset=utf-8"),
        ("/app.js", "text/javascript; charset=utf-8"),
        ("/app.css", "text/css; charset=utf-8"),
        ("/favicon.svg", "image/svg+xml"),
    ] {
        let request = Request::builder().uri(path).header(header::HOST, format!("localhost:{PORT}"));
        let (status, headers, _) = send(&app, request.body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(headers[header::CONTENT_TYPE], ty);
        assert_security_headers(&headers);
    }
    let (status, headers, _) = get(&app, "/nope").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_security_headers(&headers);
    // The page loads no inline script and nothing from elsewhere.
    let html = assets::INDEX_HTML;
    assert!(!html.contains("<script>") && !html.contains("style=") && !html.contains("http"));
}

#[tokio::test]
async fn api_requires_the_token() {
    let app = app(Fake::new());
    let host = format!("127.0.0.1:{PORT}");
    let wrong = format!("Bearer {}", TOKEN.replace('0', "1"));
    for auth in [None, Some("Bearer"), Some("Bearer "), Some(wrong.as_str()), Some(TOKEN), Some("Basic abc")] {
        for (method, path) in [("GET", "/api/schema"), ("GET", "/api/runs"), ("POST", "/api/runs"), ("GET", "/api/x")] {
            let mut r = Request::builder().method(method).uri(path).header(header::HOST, &host);
            if let Some(a) = auth {
                r = r.header(header::AUTHORIZATION, a);
            }
            let (status, headers, body) = send(&app, r.body(Body::empty()).unwrap()).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path} with {auth:?}");
            assert_eq!(headers[header::CACHE_CONTROL], "no-store");
            assert_security_headers(&headers);
            let body: Json = serde_json::from_slice(&body).unwrap();
            assert!(body["error"].as_str().unwrap().contains("token"));
        }
    }
    let (status, headers, _) = get(&app, "/api/schema").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    let (status, _) = get_json(&app, "/api/nope").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn rejects_foreign_host() {
    let app = app(Fake::new());
    for host in [
        Some("evil.example:4321"),
        Some("127.0.0.1"),
        Some("127.0.0.1:4322"),
        Some("localhost"),
        Some("0.0.0.0:4321"),
        Some("[::1]:4321"),
        None,
    ] {
        for path in ["/", "/app.js", "/api/schema"] {
            let mut r = Request::builder().uri(path).header(header::AUTHORIZATION, format!("Bearer {TOKEN}"));
            if let Some(h) = host {
                r = r.header(header::HOST, h);
            }
            let (status, headers, _) = send(&app, r.body(Body::empty()).unwrap()).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path} with Host {host:?}");
            assert_security_headers(&headers);
        }
    }
    // An absolute-form target naming another authority.
    let r = req("GET", "http://evil.example:4321/api/schema").body(Body::empty()).unwrap();
    assert_eq!(send(&app, r).await.0, StatusCode::FORBIDDEN);
    let r = req("GET", "/api/schema").header(header::HOST, format!("localhost:{PORT}"));
    let mut r = r.body(Body::empty()).unwrap();
    r.headers_mut().insert(header::HOST, format!("localhost:{PORT}").parse().unwrap());
    assert_eq!(send(&app, r).await.0, StatusCode::OK);
}

#[tokio::test]
async fn rejects_foreign_origin() {
    let app = app(Fake::new());
    for origin in
        ["http://evil.example", "null", "http://127.0.0.1:9999", "https://127.0.0.1:4321", "http://localhost:4321"]
    {
        for (method, path) in [("GET", "/api/schema"), ("POST", "/api/runs"), ("GET", "/")] {
            let r = req(method, path).header(header::ORIGIN, origin).body(Body::empty()).unwrap();
            let (status, _, _) = send(&app, r).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path} from {origin}");
        }
    }
    // Same origin is fine.
    let r = req("GET", "/api/schema").header(header::ORIGIN, format!("http://127.0.0.1:{PORT}"));
    assert_eq!(send(&app, r.body(Body::empty()).unwrap()).await.0, StatusCode::OK);
    // A cross-site fetch is refused even without an Origin header.
    let r = req("GET", "/api/schema").header("sec-fetch-site", "cross-site");
    assert_eq!(send(&app, r.body(Body::empty()).unwrap()).await.0, StatusCode::FORBIDDEN);
    let r = req("GET", "/api/schema").header("sec-fetch-site", "same-origin");
    assert_eq!(send(&app, r.body(Body::empty()).unwrap()).await.0, StatusCode::OK);
    // Pre-flight requests get no CORS approval.
    let r = req("OPTIONS", "/api/runs")
        .header(header::ORIGIN, "http://evil.example")
        .header("access-control-request-method", "POST");
    let (status, headers, _) = send(&app, r.body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_security_headers(&headers);
}

#[tokio::test]
async fn schema_endpoint() {
    let fake = Fake::new();
    let app = app(fake.clone());
    let (status, body) = get_json(&app, "/api/schema").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, serde_json::to_value(schema()).unwrap());
    assert_eq!(body["root"]["modules"][0]["recipes"][0]["path"], json!(["db", "migrate"]));

    *fake.schema.lock().unwrap() = Err("jigfile:3:1: error: unexpected token".into());
    let (status, body) = get_json(&app, "/api/schema").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["error"], "jigfile:3:1: error: unexpected token");
    let (status, body) = post_json(&app, "/api/runs", json!({ "recipe": ["build"] })).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body["error"].as_str().unwrap().contains("unexpected token"));
}

#[tokio::test]
async fn choices_endpoint() {
    let fake = Fake::new();
    let app = app(fake.clone());
    let (status, body) = get_json(&app, "/api/choices?recipe=db/migrate&param=branch").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "values": ["main", "develop"] }));
    for path in [
        "/api/choices?recipe=db/migrate&param=target",
        "/api/choices?recipe=db/migrate&param=nope",
        "/api/choices?recipe=db/nope&param=branch",
    ] {
        let (status, body) = get_json(&app, path).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert!(body["error"].is_string());
    }
    assert_eq!(get_json(&app, "/api/choices?recipe=db/migrate").await.0, StatusCode::BAD_REQUEST);
    fake.invocations.lock().unwrap().push(Invocation::new(["slow"]));
    let (status, body) = get_json(&app, "/api/choices?recipe=db/migrate&param=branch").await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(body["error"], "git: not a repository");
}

#[tokio::test]
async fn validates_run_requests() {
    let fake = Fake::new();
    let app = app(fake.clone());
    let (status, body) = post_json(&app, "/api/runs", json!({ "recipe": ["nope"] })).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "unknown recipe `nope`");
    let (status, _) = post_json(&app, "/api/runs", json!({ "recipe": ["db"] })).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, body) = post_json(
        &app,
        "/api/runs",
        json!({ "recipe": ["build"], "args": { "jobs": 100, "release": "maybe", "colour": true } }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "invalid arguments");
    assert_eq!(body["fields"]["jobs"], "100 is not between 1 and 64");
    assert_eq!(body["fields"]["release"], "expected `true` or `false`, got `maybe`");
    assert_eq!(body["fields"]["colour"], "unknown parameter `colour`");

    let (status, body) =
        post_json(&app, "/api/runs", json!({ "recipe": ["deploy"], "args": { "tag": "x", "token": null } })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["fields"]["env"], "a value is required");
    assert_eq!(body["fields"]["tag"], "expected a list, got a string");
    assert_eq!(body["fields"]["token"], "expected a secret");
    let (status, body) = post_json(&app, "/api/runs", json!({ "recipe": ["deploy"], "args": { "env": "qa" } })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["fields"]["env"], "expected one of dev, prod, got `qa`");

    // There is no way to smuggle in a command.
    let (status, body) =
        post_json(&app, "/api/runs", json!({ "recipe": ["build"], "command": "rm -rf /", "args": {} })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["error"].as_str().unwrap().contains("unknown field `command`"));
    let (status, _) = post_json(&app, "/api/runs", json!({ "recipe": "build" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let r = req("POST", "/api/runs").header(header::CONTENT_TYPE, "application/json").body(Body::from("{")).unwrap();
    assert_eq!(send(&app, r).await.0, StatusCode::BAD_REQUEST);

    assert!(fake.invocations.lock().unwrap().is_empty(), "nothing ran");
}

async fn wait_finished(app: &Router, id: &str) -> Vec<(Option<u64>, Json)> {
    // The events stream only ends once the run has finished.
    tokio::time::timeout(Duration::from_secs(10), events(app, id)).await.expect("run finished")
}

#[tokio::test]
async fn run_lifecycle_and_replay() {
    let fake = Fake::new();
    let app = app(fake.clone());
    let id = start(&app, json!({ "recipe": ["build"], "args": { "jobs": "4", "release": true } })).await;
    let all = wait_finished(&app, &id).await;
    let types: Vec<_> = all.iter().map(|(_, e)| e["type"].as_str().unwrap()).collect();
    assert_eq!(types, ["step_started", "output", "output", "step_finished", "run_finished"]);
    let ids: Vec<_> = all.iter().map(|(i, _)| i.unwrap()).collect();
    assert_eq!(ids, [0, 1, 2, 3, 4]);
    assert_eq!(all[1].1["data"], "\u{1b}[32mhello\u{1b}[0m\n");
    assert_eq!(all[4].1["status"], json!({ "kind": "success" }));

    // The engine got canonical values.
    let inv = fake.invocations.lock().unwrap()[0].clone();
    assert_eq!(inv.recipe, ["build"]);
    assert_eq!(inv.args["jobs"], Value::Int(4));
    assert_eq!(inv.args["release"], Value::Bool(true));

    // Replay from an index, and resume after Last-Event-ID.
    let (_, _, body) = get(&app, &format!("/api/runs/{id}/events?from=2")).await;
    let ids: Vec<_> = parse_sse(&body).iter().map(|(i, _)| i.unwrap()).collect();
    assert_eq!(ids, [2, 3, 4]);
    let r = req("GET", &format!("/api/runs/{id}/events")).header("last-event-id", "3");
    let (_, _, body) = send(&app, r.body(Body::empty()).unwrap()).await;
    let ids: Vec<_> = parse_sse(&body).iter().map(|(i, _)| i.unwrap()).collect();
    assert_eq!(ids, [4]);
    let (_, _, body) = get(&app, &format!("/api/runs/{id}/events?from=99")).await;
    assert!(body.is_empty());
    assert_eq!(get(&app, &format!("/api/runs/{id}/events?from=-1")).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(get(&app, "/api/runs/999/events").await.0, StatusCode::NOT_FOUND);

    let (status, body) = get_json(&app, "/api/runs").await;
    assert_eq!(status, StatusCode::OK);
    let run = &body["runs"][0];
    assert_eq!(run["id"], id.as_str());
    assert_eq!(run["recipe"], json!(["build"]));
    assert_eq!(run["args"], json!({ "jobs": 4, "release": true }));
    assert_eq!(run["command"], "jig build --release --jobs 4");
    assert_eq!(run["status"], json!({ "kind": "success" }));
    assert_eq!(run["running"], false);
    assert_eq!(run["duration_ms"], 2);
    assert!(run["started_at"].as_u64().unwrap() > 1_600_000_000_000);
}

#[tokio::test]
async fn live_stream_follows_the_run() {
    let app = app(Fake::new());
    let id = start(&app, json!({ "recipe": ["slow"] })).await;
    let resp = app.clone().oneshot(req("GET", &format!("/api/runs/{id}/events")).body(Body::empty()).unwrap());
    let mut stream = resp.await.unwrap().into_body().into_data_stream();
    // Read a few live chunks, then cancel and read to the end.
    let mut seen = Vec::new();
    while seen.iter().filter(|(_, e): &&(Option<u64>, Json)| e["type"] == "output").count() < 3 {
        let chunk = tokio::time::timeout(Duration::from_secs(5), stream.next()).await.unwrap().unwrap().unwrap();
        seen.extend(parse_sse(&chunk));
    }
    let (_, body) = get_json(&app, "/api/runs").await;
    assert_eq!(body["runs"][0]["running"], true);
    assert_eq!(body["runs"][0]["status"], Json::Null);

    let (status, body) = post_json(&app, &format!("/api/runs/{id}/cancel"), json!({})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body["cancelled"], true);
    while let Some(chunk) = tokio::time::timeout(Duration::from_secs(5), stream.next()).await.unwrap() {
        seen.extend(parse_sse(&chunk.unwrap()));
    }
    let ids: Vec<_> = seen.iter().map(|(i, _)| i.unwrap()).collect();
    assert_eq!(ids, (0..ids.len() as u64).collect::<Vec<_>>(), "in order, no gaps");
    let last = &seen.last().unwrap().1;
    assert_eq!(last["type"], "run_finished");
    assert_eq!(last["status"], json!({ "kind": "cancelled" }));

    let (status, body) = post_json(&app, &format!("/api/runs/{id}/cancel"), json!({})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body["cancelled"], false);
    assert_eq!(post_json(&app, "/api/runs/nope/cancel", json!({})).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn secrets_are_redacted() {
    let fake = Fake::new();
    let app = app(fake.clone());
    let args = json!({ "env": "prod", "token": SECRET, "tag": ["a b", "c"] });
    let id = start(&app, json!({ "recipe": ["deploy"], "args": args, "confirmed": true })).await;
    let all = wait_finished(&app, &id).await;
    // The engine gets the real value...
    assert_eq!(fake.invocations.lock().unwrap()[0].args["token"], Value::from(SECRET));
    // ...but nothing the API returns contains it.
    let (_, _, events_body) = get(&app, &format!("/api/runs/{id}/events")).await;
    let (_, _, runs_body) = get(&app, "/api/runs").await;
    for body in [&events_body, &runs_body] {
        assert!(!String::from_utf8_lossy(body).contains(SECRET));
    }
    assert!(all.iter().any(|(_, e)| e["type"] == "output" && e["data"] == "using token ••••\n"));
    let note = all.iter().find(|(_, e)| e["type"] == "confirm").unwrap();
    assert_eq!(note.1["answer"], true);
    assert_eq!(all.last().unwrap().1["status"], json!({ "kind": "success" }));
    let runs: Json = serde_json::from_slice(&runs_body).unwrap();
    assert_eq!(runs["runs"][0]["args"]["token"], "••••");
    assert_eq!(runs["runs"][0]["command"], "jig deploy prod --token •••• --tag 'a b' --tag c");
}

#[tokio::test]
async fn confirmation_follows_the_request_flag() {
    let app = app(Fake::new());
    let id = start(&app, json!({ "recipe": ["deploy"], "args": { "env": "dev" } })).await;
    let all = wait_finished(&app, &id).await;
    let note = all.iter().find(|(_, e)| e["type"] == "confirm").unwrap();
    assert_eq!(note.1["answer"], false);
    assert_eq!(note.1["message"], "Sure?");
    assert_eq!(all.last().unwrap().1["status"]["kind"], "error");
}

#[tokio::test]
async fn history_is_bounded() {
    let app = app_with(Fake::new(), Limits { max_runs: 3, ..Limits::default() });
    let mut ids = Vec::new();
    for _ in 0..5 {
        let id = start(&app, json!({ "recipe": ["build"] })).await;
        wait_finished(&app, &id).await;
        ids.push(id);
    }
    let (_, body) = get_json(&app, "/api/runs").await;
    let listed: Vec<_> = body["runs"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap()).collect();
    assert_eq!(listed, [&ids[4], &ids[3], &ids[2]]);
    assert_eq!(get(&app, &format!("/api/runs/{}/events", ids[0])).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn concurrent_runs_are_bounded() {
    let app = app_with(Fake::new(), Limits { max_running: 2, ..Limits::default() });
    let a = start(&app, json!({ "recipe": ["slow"] })).await;
    let b = start(&app, json!({ "recipe": ["slow"] })).await;
    assert_ne!(a, b);
    let (status, _) = post_json(&app, "/api/runs", json!({ "recipe": ["slow"] })).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    for id in [&a, &b] {
        post_json(&app, &format!("/api/runs/{id}/cancel"), json!({})).await;
        wait_finished(&app, id).await;
    }
    start(&app, json!({ "recipe": ["build"] })).await;
}

#[tokio::test]
async fn output_is_capped() {
    let app = app_with(Fake::new(), Limits { max_output_bytes: 1000, ..Limits::default() });
    let id = start(&app, json!({ "recipe": ["spam"] })).await;
    // A live reader may see output before it is dropped; replay afterwards.
    wait_finished(&app, &id).await;
    let all = events(&app, &id).await;
    // The marker comes first, then the step header that was kept, then the
    // newest output, then the end.
    assert_eq!(all[0].0, None);
    assert_eq!(all[0].1["type"], "output_truncated");
    assert_eq!(all[1].1["type"], "step_started");
    // The cap is on the stored (JSON) size of the kept output.
    let outputs: Vec<_> = all.iter().filter(|(_, e)| e["type"] == "output").collect();
    let stored: usize = outputs.iter().map(|(_, e)| e.to_string().len()).sum();
    let kept = outputs.len();
    assert!(stored <= 1000 && kept >= 5, "{kept} events, {stored} bytes");
    assert_eq!(all[0].1["dropped_bytes"], (50 - kept) * 100, "raw bytes dropped");
    assert!(outputs[0].1["data"].as_str().unwrap().starts_with(&format!("{:03}", 50 - kept)));
    assert!(outputs[kept - 1].1["data"].as_str().unwrap().starts_with("049"));
    assert_eq!(all.last().unwrap().1["type"], "run_finished");
    // Resuming after the dropped region needs no marker.
    let (_, _, body) = get(&app, &format!("/api/runs/{id}/events?from=48")).await;
    assert_eq!(parse_sse(&body)[0].0, Some(48));
}

#[tokio::test]
async fn watch_stream_reports_changes() {
    let file = std::env::temp_dir().join(format!("jig-server-watch-{}.jig", std::process::id()));
    std::fs::write(&file, "a").unwrap();
    let fake = Fake::new();
    fake.paths.lock().unwrap().push(file.clone());
    let limits = Limits {
        poll_interval: Duration::from_millis(20),
        keepalive: Duration::from_millis(500),
        ..Default::default()
    };
    let state = AppState::new(fake, PORT, TOKEN.into(), limits);
    let app = api::router(state.clone());
    let resp = app.clone().oneshot(req("GET", "/api/events").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(resp.headers()[header::CONTENT_TYPE], "text/event-stream; charset=utf-8");
    let mut stream = resp.into_body().into_data_stream();
    let mut next = async || {
        let chunk = tokio::time::timeout(Duration::from_secs(5), stream.next()).await.unwrap();
        chunk.map(|c| String::from_utf8(c.unwrap().to_vec()).unwrap())
    };
    assert_eq!(next().await.unwrap(), "data: {\"type\":\"connected\"}\n\n");
    std::fs::write(&file, "a longer file").unwrap();
    assert_eq!(next().await.unwrap(), "data: {\"type\":\"schema_changed\"}\n\n");
    assert_eq!(next().await.unwrap(), ": keepalive\n\n");
    std::fs::remove_file(&file).unwrap();
    assert_eq!(next().await.unwrap(), "data: {\"type\":\"schema_changed\"}\n\n");
    state.begin_shutdown();
    assert_eq!(next().await, None, "the stream ends on shutdown");
}

/// A real server on an ephemeral loopback port.
struct TcpServer {
    runtime: tokio::runtime::Runtime,
    port: u16,
    token: String,
    stop: tokio::sync::oneshot::Sender<()>,
    handle: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl TcpServer {
    fn start(fake: Arc<Fake>, limits: Limits) -> TcpServer {
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        let (url_tx, url_rx) = std::sync::mpsc::channel();
        let (stop, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let token = generate_token().unwrap();
        let shutdown = async move {
            let _ = stop_rx.await;
        };
        let handle = runtime.spawn(run_server(fake, 0, token.clone(), limits, shutdown, move |url, _| {
            url_tx.send(url.to_string()).unwrap();
        }));
        let url = url_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let rest = url.strip_prefix("http://127.0.0.1:").expect("bound to loopback");
        let (port, fragment) = rest.split_once('/').unwrap();
        assert_eq!(fragment, format!("#token={token}"));
        let port: u16 = port.parse().unwrap();
        assert_ne!(port, 0);
        TcpServer { runtime, port, token, stop, handle }
    }

    fn connect(&self) -> std::net::TcpStream {
        let conn = std::net::TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        conn
    }

    fn request(&self, path: &str, auth: bool, close: bool) -> String {
        let auth = if auth { format!("Authorization: Bearer {}\r\n", self.token) } else { String::new() };
        let close = if close { "Connection: close\r\n" } else { "" };
        format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{auth}{close}\r\n", self.port)
    }

    /// Stop and wait for the server to finish.
    fn stop(self) {
        let _ = self.stop.send(());
        let done = self.runtime.block_on(async { tokio::time::timeout(Duration::from_secs(6), self.handle).await });
        done.expect("server stopped in time").unwrap().unwrap();
        assert!(std::net::TcpStream::connect(("127.0.0.1", self.port)).is_err(), "no longer listening");
    }
}

/// Read until EOF (or the socket's read timeout).
fn read_all(conn: &mut std::net::TcpStream) -> String {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match conn.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => out.extend_from_slice(&buf[..n]),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[test]
fn serves_over_tcp_and_shuts_down() {
    let server = TcpServer::start(Fake::new(), Limits::default());
    let mut conn = server.connect();
    conn.write_all(server.request("/api/schema", true, true).as_bytes()).unwrap();
    let ok = read_all(&mut conn);
    assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
    assert!(ok.contains("\"jigfile\":\"/project/jigfile\""));
    let mut conn = server.connect();
    conn.write_all(server.request("/api/schema", false, true).as_bytes()).unwrap();
    assert!(read_all(&mut conn).starts_with("HTTP/1.1 401"));
    // An idle keep-alive connection does not hold up shutdown.
    let mut idle = server.connect();
    idle.write_all(server.request("/", false, false).as_bytes()).unwrap();
    let mut first = [0u8; 12];
    idle.read_exact(&mut first).unwrap();
    assert_eq!(&first, b"HTTP/1.1 200");
    server.stop();
}

#[test]
fn slow_and_idle_connections_are_dropped() {
    let limits = Limits { header_timeout: Duration::from_millis(300), ..Limits::default() };
    let server = TcpServer::start(Fake::new(), limits);
    // Headers that never finish.
    let mut slow = server.connect();
    slow.write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1").unwrap();
    let started = std::time::Instant::now();
    let reply = read_all(&mut slow);
    let waited = started.elapsed();
    assert!(waited >= Duration::from_millis(250) && waited < Duration::from_secs(3), "{waited:?}");
    assert!(!reply.starts_with("HTTP/1.1 200"), "{reply}");
    // A connection that says nothing at all.
    let mut silent = server.connect();
    let started = std::time::Instant::now();
    read_all(&mut silent);
    assert!(started.elapsed() < Duration::from_secs(3));
    // An idle keep-alive connection after a complete request.
    let mut idle = server.connect();
    idle.write_all(server.request("/favicon.svg", false, false).as_bytes()).unwrap();
    let started = std::time::Instant::now();
    let reply = read_all(&mut idle);
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    assert!(started.elapsed() < Duration::from_secs(3), "closed once idle");
    server.stop();
}

#[test]
fn connection_cap_holds() {
    let limits = Limits { max_connections: 2, header_timeout: Duration::from_secs(10), ..Limits::default() };
    let server = TcpServer::start(Fake::new(), limits);
    let hog1 = server.connect();
    let _hog2 = server.connect();
    std::thread::sleep(Duration::from_millis(200));
    // The kernel accepts the third connection but the server does not
    // serve it while both slots are taken.
    let mut third = server.connect();
    third.write_all(server.request("/favicon.svg", false, true).as_bytes()).unwrap();
    third.set_read_timeout(Some(Duration::from_millis(600))).unwrap();
    let mut buf = [0u8; 64];
    let early = third.read(&mut buf);
    assert!(early.is_err(), "served beyond the cap: {early:?}");
    // Freeing a slot lets it through.
    drop(hog1);
    third.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let reply = read_all(&mut third);
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    server.stop();
}

#[test]
fn streams_outlive_the_header_timeout() {
    let limits = Limits {
        header_timeout: Duration::from_millis(200),
        poll_interval: Duration::from_millis(50),
        keepalive: Duration::from_millis(100),
        ..Limits::default()
    };
    let server = TcpServer::start(Fake::new(), limits);
    let mut conn = server.connect();
    conn.write_all(server.request("/api/events", true, false).as_bytes()).unwrap();
    conn.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
    let started = std::time::Instant::now();
    let mut text = String::new();
    let mut buf = [0u8; 4096];
    while started.elapsed() < Duration::from_millis(1200) {
        let n = conn.read(&mut buf).expect("stream still open");
        assert_ne!(n, 0, "stream closed early: {text}");
        text.push_str(&String::from_utf8_lossy(&buf[..n]));
    }
    assert!(text.contains("{\"type\":\"connected\"}"), "{text}");
    assert!(text.matches(": keepalive").count() >= 5, "{text}");
    server.stop();
}

#[test]
fn shutdown_cancels_running_recipes() {
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let state = AppState::new(Fake::new(), PORT, TOKEN.into(), Limits::default());
        let app = api::router(state.clone());
        let id = start(&app, json!({ "recipe": ["slow"] })).await;
        state.begin_shutdown();
        let all = wait_finished(&app, &id).await;
        assert_eq!(all.last().unwrap().1["status"], json!({ "kind": "cancelled" }));
    });
}

#[tokio::test]
async fn choices_lookups_are_cancelled() {
    const SLOW: &str = "/api/choices?recipe=db/migrate&param=slow-branch";
    let fake = Fake::new();
    let limits = Limits { choices_timeout: Duration::from_millis(100), max_choices: 2, ..Limits::default() };
    let state = AppState::new(fake.clone(), PORT, TOKEN.into(), limits);
    let app = api::router(state.clone());

    // On timeout.
    let (status, body) = get_json(&app, SLOW).await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{body}");
    fake.wait_lookups(1, 1).await;

    // When the client goes away.
    let pending = tokio::spawn({
        let app = app.clone();
        async move { get(&app, SLOW).await }
    });
    fake.wait_lookups(2, 1).await;
    pending.abort();
    fake.wait_lookups(2, 2).await;

    // At shutdown, with the slots full meanwhile.
    let slow = AppState::new(fake.clone(), PORT, TOKEN.into(), Limits { max_choices: 1, ..Limits::default() });
    let slow_app = api::router(slow.clone());
    let first = tokio::spawn({
        let app = slow_app.clone();
        async move { get_json(&app, SLOW).await }
    });
    fake.wait_lookups(3, 2).await;
    let (status, _) = get_json(&slow_app, SLOW).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "one slot");
    slow.begin_shutdown();
    let (status, body) = tokio::time::timeout(Duration::from_secs(5), first).await.unwrap().unwrap();
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(body["error"], "cancelled");
    fake.wait_lookups(3, 3).await;
    // The slot is free again once the backend returned.
    let (status, _) = get_json(&slow_app, "/api/choices?recipe=db/migrate&param=branch").await;
    assert_eq!(status, StatusCode::OK);
    // A lookup started after shutdown is cancelled at once.
    let (status, _) = get_json(&slow_app, SLOW).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    fake.wait_lookups(4, 4).await;
}

#[tokio::test]
async fn huge_event_ids_do_not_panic() {
    let app = app(Fake::new());
    let id = start(&app, json!({ "recipe": ["build"] })).await;
    wait_finished(&app, &id).await;
    let r = req("GET", &format!("/api/runs/{id}/events")).header("last-event-id", u64::MAX.to_string());
    let (status, _, body) = send(&app, r.body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.is_empty());
    let (status, _, body) = get(&app, &format!("/api/runs/{id}/events?from={}", u64::MAX)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.is_empty());
    let (status, _, _) = get(&app, &format!("/api/runs/{id}/events?from=18446744073709551616")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn port_80_accepts_hosts_without_a_port() {
    let app = api::router(AppState::new(Fake::new(), 80, TOKEN.into(), Limits::default()));
    for host in ["127.0.0.1", "localhost", "127.0.0.1:80", "localhost:80"] {
        let mut r = req("GET", "/api/schema").body(Body::empty()).unwrap();
        r.headers_mut().insert(header::HOST, host.parse().unwrap());
        r.headers_mut().insert(header::ORIGIN, format!("http://{host}").parse().unwrap());
        assert_eq!(send(&app, r).await.0, StatusCode::OK, "{host}");
    }
    let mut r = req("GET", "/api/schema").body(Body::empty()).unwrap();
    r.headers_mut().insert(header::HOST, "evil.example".parse().unwrap());
    assert_eq!(send(&app, r).await.0, StatusCode::FORBIDDEN);
}
