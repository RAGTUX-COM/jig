//! `jig --lsp`, spoken to as an editor does: framed JSON-RPC on stdin and
//! stdout.

#[macro_use]
mod common;

use common::Project;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// A running `jig --lsp`; killed on drop, even when the test panics.
struct Lsp {
    child: Child,
    stdin: ChildStdin,
    messages: mpsc::Receiver<Value>,
    next_id: i64,
}

impl Drop for Lsp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Lsp {
    fn start(project: &Project) -> Lsp {
        let mut child = project
            .jig()
            .arg("--lsp")
            .command()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start jig --lsp");
        let stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let (sender, messages) = mpsc::channel();
        std::thread::spawn(move || {
            loop {
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    if stdout.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let line = line.trim_end();
                    if line.is_empty() {
                        break;
                    }
                    if let Some(value) = line.strip_prefix("Content-Length: ") {
                        length = value.parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                stdout.read_exact(&mut body).unwrap();
                if sender.send(serde_json::from_slice(&body).unwrap()).is_err() {
                    return;
                }
            }
        });
        let mut lsp = Lsp { child, stdin, messages, next_id: 0 };
        let result = lsp.request("initialize", json!({ "processId": null, "rootUri": null, "capabilities": {} }));
        assert_eq!(result["result"]["capabilities"]["positionEncoding"], "utf-16");
        assert_eq!(result["result"]["capabilities"]["textDocumentSync"]["change"], 1);
        lsp.notify("initialized", json!({}));
        lsp
    }

    fn send(&mut self, message: Value) {
        let body = message.to_string();
        write!(self.stdin, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        self.stdin.flush().unwrap();
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    /// The response to a request, past the notifications before it.
    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        loop {
            let message = self.next();
            if message["id"] == id {
                return message;
            }
        }
    }

    fn next(&mut self) -> Value {
        self.messages.recv_timeout(Duration::from_secs(20)).expect("a message from jig --lsp")
    }

    /// The next diagnostics published for `uri`.
    fn diagnostics(&mut self, uri: &str) -> Vec<Value> {
        loop {
            let message = self.next();
            if message["method"] == "textDocument/publishDiagnostics" && message["params"]["uri"] == uri {
                return message["params"]["diagnostics"].as_array().unwrap().clone();
            }
        }
    }

    fn open(&mut self, uri: &str, text: &str) {
        let document = json!({ "uri": uri, "languageId": "jig", "version": 1, "text": text });
        self.notify("textDocument/didOpen", json!({ "textDocument": document }));
    }

    fn change(&mut self, uri: &str, version: i64, text: &str) {
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": uri, "version": version },
                "contentChanges": [{ "text": text }],
            }),
        );
    }

    fn exit(mut self) -> i32 {
        let response = self.request("shutdown", Value::Null);
        assert_eq!(response["result"], Value::Null);
        self.notify("exit", Value::Null);
        common::wait_with_timeout(&mut self.child, Duration::from_secs(10)).expect("jig --lsp exits").code().unwrap()
    }
}

fn uri(path: &Path) -> String {
    let path = path.canonicalize().unwrap();
    format!("file://{}", path.display())
}

#[test]
fn an_unsaved_document_is_checked_as_it_is_typed() {
    let project = Project::new("build:\n    echo ok\n");
    let jigfile = uri(&project.join("jigfile"));
    let mut lsp = Lsp::start(&project);

    // The editor's text, not the disk's.
    lsp.open(&jigfile, "build: tset\n    echo ok\n\ntest:\n    echo test\n");
    let diagnostics = lsp.diagnostics(&jigfile);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:#?}");
    let problem = &diagnostics[0];
    assert_eq!(problem["severity"], 1);
    assert_eq!(problem["source"], "jig");
    let message = problem["message"].as_str().unwrap();
    assert!(message.contains("`tset`") && message.contains("`test`"), "{message}");
    assert_eq!(problem["range"]["start"], json!({ "line": 0, "character": 7 }));
    assert_eq!(problem["range"]["end"], json!({ "line": 0, "character": 11 }));

    lsp.change(&jigfile, 2, "build: test\n    echo ok\n\ntest:\n    echo test\n");
    assert_eq!(lsp.diagnostics(&jigfile), Vec::<Value>::new());

    assert_eq!(lsp.exit(), 0);
}

#[test]
fn a_modules_problem_is_published_to_the_module() {
    let project = Project::new("mod db\n\nbuild:\n    echo ok\n");
    project.file("db.jig", "migrate:\n    echo ok\n");
    let jigfile = uri(&project.join("jigfile"));
    let db = uri(&project.join("db.jig"));
    let mut lsp = Lsp::start(&project);

    lsp.open(&db, "migrate(--steps: int = \"two\"):\n    echo {{steps}}\n");
    let mut published = std::collections::HashMap::new();
    while !(published.contains_key(&db) && published.contains_key(&jigfile)) {
        let message = lsp.next();
        if message["method"] == "textDocument/publishDiagnostics" {
            published.insert(
                message["params"]["uri"].as_str().unwrap().to_string(),
                message["params"]["diagnostics"].clone(),
            );
        }
    }
    assert_eq!(published[&jigfile], json!([]));
    let problems = published[&db].as_array().unwrap();
    assert_eq!(problems.len(), 1, "{problems:#?}");
    assert_eq!(problems[0]["range"]["start"]["line"], 0);

    // Closing it clears what was said of it.
    lsp.notify("textDocument/didClose", json!({ "textDocument": { "uri": db } }));
    assert_eq!(lsp.diagnostics(&db), Vec::<Value>::new());
    assert_eq!(lsp.exit(), 0);
}

#[test]
fn checking_runs_no_command() {
    let project = Project::new("build:\n    echo ok\n");
    let jigfile = uri(&project.join("jigfile"));
    let mut lsp = Lsp::start(&project);
    lsp.open(
        &jigfile,
        "v := `touch ran-backtick`\n\nbuild(--b: [choices(`touch ran-choices`)] = []):\n    touch ran-body {{v}}\n",
    );
    lsp.diagnostics(&jigfile);
    assert!(!project.exists("ran-backtick") && !project.exists("ran-choices") && !project.exists("ran-body"));
    assert_eq!(lsp.exit(), 0);
}

#[test]
fn a_request_it_has_no_answer_for_is_refused() {
    let project = Project::new("build:\n    echo ok\n");
    let mut lsp = Lsp::start(&project);
    let response = lsp.request("textDocument/hover", json!({}));
    assert_eq!(response["error"]["code"], -32601);
    assert_eq!(lsp.exit(), 0);
}
