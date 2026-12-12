//! `serve` stops cleanly on SIGINT, SIGTERM, SIGHUP and SIGQUIT, cancelling
//! running recipes first. Each case runs the server in a child process (this
//! test binary re-executed), since signals would otherwise hit the harness.
#![cfg(unix)]

use jig_model::schema::{ModuleSchema, RecipeSchema, SourceLocation};
use jig_model::{CancelToken, EventSink, Invocation, RunEvent, Schema, StepStatus};
use jig_server::{Backend, ServeOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

const CHILD_ENV: &str = "JIG_SERVER_SIGNAL_CHILD";

struct Waiter;

impl Backend for Waiter {
    fn schema(&self) -> Result<Schema, String> {
        let wait = RecipeSchema {
            name: "wait".into(),
            path: vec!["wait".into()],
            doc: None,
            group: None,
            private: false,
            aliases: vec![],
            hidden_aliases: vec![],
            params: vec![],
            examples: vec![],
            dependencies: vec![],
            confirm: false,
            source: SourceLocation { file: "jigfile".into(), line: 1 },
        };
        let root = ModuleSchema {
            name: String::new(),
            path: vec![],
            doc: None,
            group: None,
            private: false,
            source: "jigfile".into(),
            default_recipe: None,
            recipes: vec![wait],
            modules: vec![],
        };
        Ok(Schema { jigfile: "/p/jigfile".into(), root })
    }
    fn watch_paths(&self) -> Vec<PathBuf> {
        vec![]
    }
    fn choices(&self, _: &[String], _: &str, _: CancelToken) -> Result<Vec<String>, String> {
        Ok(vec![])
    }
    fn run(&self, _: &Invocation, sink: &mut dyn EventSink, cancel: CancelToken) -> StepStatus {
        eprintln!("child: run started");
        let end = Instant::now() + Duration::from_secs(30);
        let status = loop {
            if cancel.is_cancelled() {
                eprintln!("child: run cancelled");
                break StepStatus::Cancelled;
            }
            if Instant::now() > end {
                break StepStatus::Success;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        sink.event(RunEvent::RunFinished { status: status.clone(), duration_ms: 0 });
        status
    }
}

/// The server half; does nothing unless started by `stops_on_signals`.
#[test]
fn signal_child() {
    if std::env::var_os(CHILD_ENV).is_none() {
        return;
    }
    jig_server::serve(Arc::new(Waiter), ServeOptions { port: 0, open: false }).unwrap();
    eprintln!("child: serve returned");
}

#[test]
fn stops_on_signals() {
    for signal in ["HUP", "QUIT", "TERM", "INT"] {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["signal_child", "--exact", "--nocapture", "--test-threads=1"])
            .env(CHILD_ENV, "1")
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
        let mut next_line = || lines.next().expect("child output").unwrap();
        let url = loop {
            let line = next_line();
            if let Some(url) = line.strip_prefix("jig: serving the web UI at ") {
                break url.to_string();
            }
        };
        let (port, token) = url.strip_prefix("http://127.0.0.1:").unwrap().split_once("/#token=").unwrap();
        let body = r#"{"recipe":["wait"]}"#;
        let mut conn = std::net::TcpStream::connect(("127.0.0.1", port.parse::<u16>().unwrap())).unwrap();
        write!(
            conn,
            "POST /api/runs HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut reply = String::new();
        conn.read_to_string(&mut reply).unwrap();
        assert!(reply.starts_with("HTTP/1.1 201"), "{reply}");
        while next_line() != "child: run started" {}

        let killed = Command::new("kill").args(["-s", signal, &child.id().to_string()]).status().unwrap();
        assert!(killed.success());
        let mut rest = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(15);
        for line in lines.by_ref() {
            rest.push(line.unwrap());
            assert!(Instant::now() < deadline, "SIG{signal}: still running: {rest:?}");
        }
        let status = child.wait().unwrap();
        assert!(status.success(), "SIG{signal}: {status:?} {rest:?}");
        assert!(rest.iter().any(|l| l == "child: run cancelled"), "SIG{signal}: {rest:?}");
        assert!(rest.iter().any(|l| l.contains("stopping the web UI")), "SIG{signal}: {rest:?}");
        assert!(rest.iter().any(|l| l == "child: serve returned"), "SIG{signal}: {rest:?}");
    }
}
