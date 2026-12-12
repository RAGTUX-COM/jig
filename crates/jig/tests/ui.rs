//! The web UI and JSON API (`jig --ui`), spoken to over raw HTTP/1.1.

#[macro_use]
mod common;

use common::Project;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// A running `jig --ui`; killed on drop, even when the test panics.
struct Server {
    child: Child,
    port: u16,
    token: String,
    /// Everything the server printed to stderr after the URL line.
    stderr: mpsc::Receiver<String>,
}

impl Drop for Server {
    fn drop(&mut self) {
        // Ask politely first so the server cancels its runs (their scripts
        // live in their own process groups), then make sure.
        let _ = std::process::Command::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .stderr(Stdio::null())
            .status();
        if common::wait_with_timeout(&mut self.child, Duration::from_secs(10)).is_none() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

impl Server {
    fn start(p: &Project) -> Server {
        // The free port can be taken between probing and binding; retry.
        let mut last = String::new();
        for _ in 0..5 {
            match Server::try_start(p, free_port()) {
                Ok(server) => return server,
                Err(e) => last = e,
            }
        }
        panic!("could not start the web UI: {last}");
    }

    fn try_start(p: &Project, port: u16) -> Result<Server, String> {
        let mut cmd = p.jig().args(["--ui", "--no-open", "--port", &port.to_string()]).command();
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| e.to_string())?;
        let stderr = child.stderr.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut seen = String::new();
        let mut server = Server { child, port, token: String::new(), stderr: rx };
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match server.stderr.recv_timeout(left) {
                Ok(line) => {
                    seen.push_str(&line);
                    seen.push('\n');
                    if let Some(at) = line.find("http://") {
                        let url = &line[at..];
                        let expected = format!("http://127.0.0.1:{port}/");
                        if !url.starts_with(&expected) {
                            return Err(format!("unexpected URL {url}"));
                        }
                        let token = url.split("token=").nth(1).ok_or("no token in URL")?;
                        server.token = token.trim().to_string();
                        return Ok(server);
                    }
                }
                Err(_) => return Err(format!("no URL printed; stderr:\n{seen}")),
            }
        }
    }

    fn request(&self, method: &str, path: &str, headers: &[(&str, &str)], body: Option<&str>) -> Response {
        let host = format!("127.0.0.1:{}", self.port);
        let auth = format!("Bearer {}", self.token);
        let mut all: Vec<(&str, &str)> = vec![("Host", &host), ("Authorization", &auth)];
        for (k, v) in headers {
            all.retain(|(name, _)| !name.eq_ignore_ascii_case(k));
            if !v.is_empty() {
                all.push((k, v));
            }
        }
        raw_request(self.port, method, path, &all, body)
    }

    fn get(&self, path: &str) -> Response {
        self.request("GET", path, &[], None)
    }

    fn post_json(&self, path: &str, body: &str) -> Response {
        self.request("POST", path, &[("Content-Type", "application/json")], Some(body))
    }

    /// Start a run and return its id.
    fn run(&self, body: &str) -> String {
        let resp = self.post_json("/api/runs", body);
        assert_eq!(resp.status, 201, "{}", resp.body);
        json_str(&resp.body, "id").expect("run id")
    }

    /// The full event stream of a run (it ends after `run_finished`).
    fn events(&self, id: &str) -> Vec<String> {
        let resp = self.get(&format!("/api/runs/{id}/events"));
        assert_eq!(resp.status, 200, "{}", resp.body);
        assert!(resp.header("content-type").unwrap_or_default().starts_with("text/event-stream"));
        resp.body
            .split("\n\n")
            .filter_map(|block| block.lines().find_map(|l| l.strip_prefix("data: ").or(l.strip_prefix("data:"))))
            .map(|s| s.trim().to_string())
            .collect()
    }
}

struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Response {
    fn header(&self, name: &str) -> Option<String> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone())
    }
}

fn raw_request(port: u16, method: &str, path: &str, headers: &[(&str, &str)], body: Option<&str>) -> Response {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("Connection: close\r\n");
    if let Some(body) = body {
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("\r\n");
    if let Some(body) = body {
        req.push_str(body);
    }
    stream.write_all(req.as_bytes()).unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    parse_response(&raw)
}

fn parse_response(raw: &[u8]) -> Response {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("end of headers");
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut body = raw[split + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap();
    let status: u16 = status_line.split(' ').nth(1).unwrap().parse().unwrap();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    if headers.iter().any(|(k, v)| k == "transfer-encoding" && v.eq_ignore_ascii_case("chunked")) {
        body = dechunk(&body);
    }
    Response { status, headers, body: String::from_utf8_lossy(&body).into_owned() }
}

fn dechunk(mut data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(eol) = data.windows(2).position(|w| w == b"\r\n") {
        let size_text = String::from_utf8_lossy(&data[..eol]);
        let size = usize::from_str_radix(size_text.split(';').next().unwrap().trim(), 16).unwrap_or(0);
        data = &data[eol + 2..];
        if size == 0 || data.len() < size {
            break;
        }
        out.extend_from_slice(&data[..size]);
        data = &data[(size + 2).min(data.len())..];
    }
    out
}

/// The string value of `"key": "..."` (first occurrence; no escapes).
fn json_str(json: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\":");
    let at = json.find(&pat)? + pat.len();
    let rest = json[at..].trim_start().strip_prefix('"')?;
    Some(rest[..rest.find('"')?].to_string())
}

const JIGFILE: &str = "\
# Say hello
hello(name: string = \"world\", --n: int(1..5) = 1, --tok: secret = \"\"):
    echo \"hello $name $n\"
    echo to-stderr >&2

slow:
    sleep 30

fail:
    exit 4

[confirm]
guarded:
    echo confirmed

mod sub
";

fn project() -> Project {
    let p = Project::new(JIGFILE);
    p.file("sub.jig", "inner(x):\n    echo \"inner $x\"\n");
    p
}

#[test]
fn url_and_token_are_printed() {
    let p = project();
    let s = Server::start(&p);
    assert_eq!(s.token.len(), 64, "{}", s.token);
    assert!(s.token.chars().all(|c| c.is_ascii_hexdigit()));
}

#[test]
fn api_requires_the_token() {
    let p = project();
    let s = Server::start(&p);
    let resp = s.request("GET", "/api/schema", &[("Authorization", "")], None);
    assert_eq!(resp.status, 401, "{}", resp.body);
    let resp = s.request("GET", "/api/schema", &[("Authorization", "Bearer nope")], None);
    assert_eq!(resp.status, 401);
    let resp = s.request(
        "POST",
        "/api/runs",
        &[("Authorization", ""), ("Content-Type", "application/json")],
        Some("{\"recipe\":[\"hello\"]}"),
    );
    assert_eq!(resp.status, 401);
    assert!(!p.exists("hello-ran"));
}

#[test]
fn wrong_host_is_forbidden() {
    let p = project();
    let s = Server::start(&p);
    for host in ["evil.example", "127.0.0.1", "127.0.0.1:1", "localhost.evil.example"] {
        let resp = s.request("GET", "/api/schema", &[("Host", host)], None);
        assert_eq!(resp.status, 403, "Host {host}: {}", resp.body);
    }
    let localhost = format!("localhost:{}", s.port);
    assert_eq!(s.request("GET", "/api/schema", &[("Host", &localhost)], None).status, 200);
    // The page itself is also protected against DNS rebinding.
    assert_eq!(s.request("GET", "/", &[("Host", "evil.example")], None).status, 403);
}

#[test]
fn cross_origin_is_forbidden() {
    let p = project();
    let s = Server::start(&p);
    let resp = s.request("GET", "/api/schema", &[("Origin", "http://evil.example")], None);
    assert_eq!(resp.status, 403);
    let own = format!("http://127.0.0.1:{}", s.port);
    assert_eq!(s.request("GET", "/api/schema", &[("Origin", &own)], None).status, 200);
}

#[test]
fn index_page_is_served() {
    let p = project();
    let s = Server::start(&p);
    let resp = s.request("GET", "/", &[("Authorization", "")], None);
    assert_eq!(resp.status, 200);
    assert!(resp.header("content-type").unwrap_or_default().contains("html"));
    assert!(resp.header("content-security-policy").is_some());
}

#[test]
fn schema() {
    let p = project();
    let s = Server::start(&p);
    let resp = s.get("/api/schema");
    assert_eq!(resp.status, 200, "{}", resp.body);
    assert!(resp.header("content-type").unwrap_or_default().contains("json"));
    for needle in ["\"hello\"", "\"slow\"", "\"guarded\"", "\"inner\"", "\"Say hello\"", "\"kind\":\"secret\""] {
        assert!(resp.body.contains(needle), "schema lacks {needle}: {}", resp.body);
    }
}

#[test]
fn run_streams_to_completion() {
    let p = project();
    let s = Server::start(&p);
    let id = s.run("{\"recipe\":[\"hello\"],\"args\":{\"name\":\"a b\",\"n\":3}}");
    let events = s.events(&id);
    assert!(events[0].contains("\"type\":\"step_started\""), "{events:?}");
    assert!(events.iter().any(|e| e.contains("\"stream\":\"stdout\"") && e.contains("hello a b 3")), "{events:?}");
    assert!(events.iter().any(|e| e.contains("\"stream\":\"stderr\"") && e.contains("to-stderr")), "{events:?}");
    let last = events.last().unwrap();
    assert!(last.contains("\"type\":\"run_finished\"") && last.contains("\"kind\":\"success\""), "{last}");
    assert_eq!(events.iter().filter(|e| e.contains("run_finished")).count(), 1);
}

#[test]
fn module_recipe_runs() {
    let p = project();
    let s = Server::start(&p);
    let id = s.run("{\"recipe\":[\"sub\",\"inner\"],\"args\":{\"x\":\"y\"}}");
    let events = s.events(&id);
    assert!(events.iter().any(|e| e.contains("inner y")), "{events:?}");
}

#[test]
fn failing_run_reports_its_code() {
    let p = project();
    let s = Server::start(&p);
    let id = s.run("{\"recipe\":[\"fail\"]}");
    let events = s.events(&id);
    let last = events.last().unwrap();
    assert!(last.contains("\"kind\":\"failed\"") && last.contains("\"code\":4"), "{last}");
}

#[test]
fn validation_errors() {
    let p = project();
    let s = Server::start(&p);
    let resp = s.post_json("/api/runs", "{\"recipe\":[\"hello\"],\"args\":{\"n\":9}}");
    assert_eq!(resp.status, 400);
    assert!(resp.body.contains("\"fields\"") && resp.body.contains("\"n\""), "{}", resp.body);
    let resp = s.post_json("/api/runs", "{\"recipe\":[\"hello\"],\"args\":{\"n\":\"x\"}}");
    assert_eq!(resp.status, 400, "{}", resp.body);
    let resp = s.post_json("/api/runs", "{\"recipe\":[\"hello\"],\"args\":{\"bogus\":1}}");
    assert_eq!(resp.status, 400, "{}", resp.body);
    assert!(resp.body.contains("bogus"));
    let resp = s.post_json("/api/runs", "{\"recipe\":[\"sub\",\"inner\"]}");
    assert_eq!(resp.status, 400, "missing required: {}", resp.body);
    let resp = s.post_json("/api/runs", "{\"recipe\":[\"nope\"]}");
    assert_eq!(resp.status, 404, "{}", resp.body);
    let resp = s.post_json("/api/runs", "not json");
    assert_eq!(resp.status, 400);
    let resp = s.post_json("/api/runs", "{\"recipe\":[\"hello\"],\"extra\":true}");
    assert_eq!(resp.status, 400);
}

#[test]
fn engine_checked_values_are_field_errors() {
    let p = Project::new(
        "pick(--branch: choices([\"main\", \"develop\"]) = \"main\", --config: path(file) = \"\"):\n    echo ok\n",
    );
    let s = Server::start(&p);
    let resp = s.post_json(
        "/api/runs",
        "{\"recipe\":[\"pick\"],\"args\":{\"branch\":\"feature\",\"config\":\"missing.toml\"}}",
    );
    assert_eq!(resp.status, 400, "{}", resp.body);
    assert!(resp.body.contains("\"fields\""), "{}", resp.body);
    assert!(resp.body.contains("is not one of the allowed values"), "{}", resp.body);
    assert!(resp.body.contains("does not exist"), "{}", resp.body);
}

#[test]
fn injection_through_the_api_is_inert() {
    let p = project();
    let s = Server::start(&p);
    let id = s.run("{\"recipe\":[\"hello\"],\"args\":{\"name\":\"$(touch PWNED); `touch PWNED2` ' \\\"\"}}");
    let events = s.events(&id);
    assert!(events.last().unwrap().contains("success"), "{events:?}");
    assert!(!p.exists("PWNED") && !p.exists("PWNED2"));
}

#[test]
fn secrets_are_redacted_in_run_list_and_output() {
    let p = Project::new("leak(--tok: secret = \"\"):\n    echo \"token is $tok\"\n");
    let s = Server::start(&p);
    let id = s.run("{\"recipe\":[\"leak\"],\"args\":{\"tok\":\"s3cr3tvalue\"}}");
    let events = s.events(&id);
    let runs = s.get("/api/runs");
    assert_eq!(runs.status, 200);
    assert!(!runs.body.contains("s3cr3tvalue"), "run list leaks the secret: {}", runs.body);
    let all = events.join("\n");
    assert!(!all.contains("s3cr3tvalue"), "event stream leaks the secret: {all}");
}

#[test]
fn confirm_requires_confirmed_flag() {
    let p = project();
    let s = Server::start(&p);
    let id = s.run("{\"recipe\":[\"guarded\"]}");
    let events = s.events(&id);
    assert!(!events.iter().any(|e| e.contains("confirmed\\n")), "ran without confirmation: {events:?}");
    assert!(events.last().unwrap().contains("run_finished"));
    let id = s.run("{\"recipe\":[\"guarded\"],\"confirmed\":true}");
    let events = s.events(&id);
    assert!(events.iter().any(|e| e.contains("confirmed\\n")), "{events:?}");
}

#[test]
fn cancel_a_running_sleep() {
    let p = project();
    let s = Server::start(&p);
    let id = s.run("{\"recipe\":[\"slow\"]}");
    // Wait for the step to start.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let runs = s.get("/api/runs");
        if runs.body.contains("\"running\":true") {
            break;
        }
        assert!(Instant::now() < deadline, "run never started: {}", runs.body);
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(300));
    let started = Instant::now();
    let resp = s.request("POST", &format!("/api/runs/{id}/cancel"), &[], None);
    assert!(resp.status == 202 || resp.status == 200, "{} {}", resp.status, resp.body);
    assert!(resp.body.contains("\"cancelled\":true"), "{}", resp.body);
    let events = s.events(&id);
    assert!(started.elapsed() < Duration::from_secs(15), "cancel took {:?}", started.elapsed());
    let last = events.last().unwrap();
    assert!(last.contains("run_finished") && last.contains("cancelled"), "{last}");
}

#[test]
fn unknown_run_id() {
    let p = project();
    let s = Server::start(&p);
    assert_eq!(s.get("/api/runs/999999/events").status, 404);
    assert_eq!(s.request("POST", "/api/runs/999999/cancel", &[], None).status, 404);
    assert_eq!(s.get("/api/nope").status, 404);
}

#[test]
fn events_replay_from_offset() {
    let p = project();
    let s = Server::start(&p);
    let id = s.run("{\"recipe\":[\"hello\"]}");
    let all = s.events(&id);
    let resp = s.get(&format!("/api/runs/{id}/events?from=2"));
    assert_eq!(resp.status, 200);
    assert!(!resp.body.contains(&all[0]), "replayed from the start");
    assert!(resp.body.contains("run_finished"));
    assert_eq!(s.get(&format!("/api/runs/{id}/events?from=x")).status, 400);
}

#[test]
fn schema_reloads_after_edit() {
    let p = project();
    let s = Server::start(&p);
    assert!(!s.get("/api/schema").body.contains("brand_new"));
    // A different length guarantees a changed stamp even with coarse mtimes.
    p.file("jigfile", &format!("{JIGFILE}\nbrand_new:\n    echo new recipe\n"));
    let resp = s.get("/api/schema");
    assert_eq!(resp.status, 200);
    assert!(resp.body.contains("brand_new"), "{}", resp.body);
    let id = s.run("{\"recipe\":[\"brand_new\"]}");
    assert!(s.events(&id).iter().any(|e| e.contains("new recipe")));
}

#[test]
fn module_edit_is_picked_up() {
    let p = project();
    let s = Server::start(&p);
    p.file("sub.jig", "inner(x):\n    echo \"inner $x\"\nadded:\n    echo added\n");
    assert!(s.get("/api/schema").body.contains("\"added\""));
}

#[test]
fn broken_jigfile_then_recovery() {
    let p = project();
    let s = Server::start(&p);
    p.file("jigfile", "broken(\n");
    let resp = s.get("/api/schema");
    assert_eq!(resp.status, 503, "{}", resp.body);
    assert!(resp.body.contains("\"error\""), "{}", resp.body);
    assert!(resp.body.contains("unclosed"), "{}", resp.body);
    let resp = s.post_json("/api/runs", "{\"recipe\":[\"hello\"]}");
    assert_eq!(resp.status, 503, "{}", resp.body);
    p.file("jigfile", JIGFILE);
    let resp = s.get("/api/schema");
    assert_eq!(resp.status, 200, "{}", resp.body);
    let id = s.run("{\"recipe\":[\"hello\"]}");
    assert!(s.events(&id).last().unwrap().contains("success"));
}

#[test]
fn broken_module_then_recovery() {
    let p = project();
    let s = Server::start(&p);
    p.file("sub.jig", "inner(x\n");
    assert_eq!(s.get("/api/schema").status, 503);
    p.file("sub.jig", "inner(x):\n    echo \"inner $x\"\n");
    assert_eq!(s.get("/api/schema").status, 200);
}

#[test]
fn watch_stream_reports_schema_changes() {
    let p = project();
    let s = Server::start(&p);
    let mut stream = TcpStream::connect(("127.0.0.1", s.port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let req =
        format!("GET /api/events HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\n\r\n", s.port, s.token);
    stream.write_all(req.as_bytes()).unwrap();
    let mut seen = Vec::new();
    let mut buf = [0u8; 4096];
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut edited = false;
    while Instant::now() < deadline {
        let n = match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        seen.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&seen);
        if !edited && text.contains("connected") {
            edited = true;
            std::thread::sleep(Duration::from_millis(200));
            p.file("jigfile", &format!("{JIGFILE}\nwatched:\n    echo\n"));
        }
        if text.contains("schema_changed") {
            return;
        }
    }
    panic!("no schema_changed event: {}", String::from_utf8_lossy(&seen));
}

#[test]
fn ui_without_jigfile_fails_cleanly() {
    let p = Project::empty();
    let out = p.jig().args(["--ui", "--no-open"]).run();
    out.code(1).stderr_has("no jigfile");
}

#[test]
fn ui_port_in_use() {
    let p = project();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let out = p.jig().args(["--ui", "--no-open", "--port", &port.to_string()]).timeout(Duration::from_secs(20)).run();
    assert!(!out.timed_out, "kept running on a busy port");
    out.code(1).stderr_has("web UI");
    drop(listener);
}

#[test]
fn sigterm_stops_the_server() {
    require!("kill");
    let p = project();
    let mut s = Server::start(&p);
    let status = std::process::Command::new("kill").args(["-TERM", &s.child.id().to_string()]).status().unwrap();
    assert!(status.success());
    let exit = common::wait_with_timeout(&mut s.child, Duration::from_secs(20));
    assert!(exit.is_some(), "server ignored SIGTERM");
}

#[test]
fn large_output_is_capped_and_the_stream_completes() {
    let p = Project::new("big:\n    head -c 6000000 /dev/zero | tr '\\0' x\n    echo\n    echo tail-marker\n");
    let s = Server::start(&p);
    let id = s.run("{\"recipe\":[\"big\"]}");
    // A live client sees everything; the cap applies to what is replayed, so
    // wait for the run to finish before reading the stream.
    let deadline = Instant::now() + Duration::from_secs(60);
    while s.get("/api/runs").body.contains("\"running\":true") {
        assert!(Instant::now() < deadline, "run did not finish");
        std::thread::sleep(Duration::from_millis(50));
    }
    let events = s.events(&id);
    let total: usize = events.iter().map(String::len).sum();
    assert!(total < 5_500_000, "{total} bytes replayed");
    let last = events.last().unwrap();
    assert!(last.contains("run_finished") && last.contains("success"), "{last}");
    assert!(events.iter().any(|e| e.contains("output_truncated")), "no output_truncated note");
    assert!(events.iter().any(|e| e.contains("tail-marker")), "the newest output was dropped");
}

#[test]
fn too_many_concurrent_runs() {
    let p = Project::new("slow:\n    sleep 30\n");
    let s = Server::start(&p);
    let mut ids = Vec::new();
    let mut limited = false;
    for _ in 0..40 {
        let resp = s.post_json("/api/runs", "{\"recipe\":[\"slow\"]}");
        if resp.status == 429 {
            limited = true;
            break;
        }
        assert_eq!(resp.status, 201, "{}", resp.body);
        ids.push(json_str(&resp.body, "id").unwrap());
    }
    for id in &ids {
        s.request("POST", &format!("/api/runs/{id}/cancel"), &[], None);
    }
    assert!(limited, "{} concurrent runs accepted", ids.len());
}

#[cfg(unix)]
#[test]
fn stopping_the_server_stops_running_scripts() {
    require!("kill", "sleep");
    let p = Project::new("slow:\n    echo $$ > pgid\n    sleep 30\n");
    let mut s = Server::start(&p);
    s.run("{\"recipe\":[\"slow\"]}");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !p.exists("pgid") || p.read("pgid").trim().is_empty() {
        assert!(Instant::now() < deadline, "script never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    let pgid = p.read("pgid").trim().to_string();
    let alive = || {
        std::process::Command::new("kill")
            .args(["-0", "--", &format!("-{pgid}")])
            .stderr(Stdio::null())
            .status()
            .map(|st| st.success())
            .unwrap_or(false)
    };
    assert!(alive(), "script group not found");
    std::process::Command::new("kill").args(["-TERM", &s.child.id().to_string()]).status().unwrap();
    assert!(common::wait_with_timeout(&mut s.child, Duration::from_secs(20)).is_some(), "server ignored SIGTERM");
    let deadline = Instant::now() + Duration::from_secs(10);
    while alive() {
        assert!(Instant::now() < deadline, "the script's process group outlived the server");
        std::thread::sleep(Duration::from_millis(50));
    }
}
