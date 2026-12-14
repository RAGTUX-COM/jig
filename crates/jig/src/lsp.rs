//! `jig --lsp`: jig's diagnostics for an editor, over the Language Server
//! Protocol on stdin and stdout.
//!
//! The server does one thing: each time a jigfile or module is opened,
//! changed or saved, it loads the project the file belongs to, with the
//! editor's unsaved documents read in place of the disk's, and publishes
//! what loading found, per file. Loading evaluates only constants, so no
//! recipe and no backtick runs.
//!
//! A document belongs to the root jigfile found from its folder upward
//! that reaches it through `mod` or `import`; a file that no root reaches
//! is checked as a root of its own.

use jig_engine::{Overlay, Project, find_jigfile};
use jig_model::{Diagnostic, Severity, SourceMap};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

/// JSON-RPC's code for a method the server does not have.
const METHOD_NOT_FOUND: i64 = -32601;
/// LSP's code for a request before `initialize`.
const NOT_INITIALIZED: i64 = -32002;
/// LSP's code for a request after `shutdown`.
const INVALID_REQUEST: i64 = -32600;

/// Serve until the editor says `exit` or closes stdin. Returns the exit code.
pub fn serve() -> i32 {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut server = Server::new(stdout.lock());
    let mut input = stdin.lock();
    loop {
        let message = match read_message(&mut input) {
            Ok(Some(message)) => message,
            // The editor went away without `exit`.
            Ok(None) => return 1,
            Err(e) => {
                eprintln!("jig --lsp: {e}");
                return 1;
            }
        };
        if let Some(code) = server.handle(&message) {
            return code;
        }
        if server.broken {
            return 1;
        }
    }
}

/// One message's body, or `None` at the end of the input.
fn read_message(input: &mut impl BufRead) -> std::io::Result<Option<Value>> {
    let mut length = None;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse::<usize>().ok();
        }
    }
    let Some(length) = length else {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "a message without Content-Length"));
    };
    let mut body = vec![0; length];
    input.read_exact(&mut body)?;
    serde_json::from_slice(&body).map(Some).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// How the editor counts a position's character.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Encoding {
    Utf8,
    Utf16,
}

struct Document {
    path: PathBuf,
}

struct Server<W: Write> {
    out: W,
    /// Writing to the editor failed: nothing more can be said.
    broken: bool,
    initialized: bool,
    shut_down: bool,
    encoding: Encoding,
    /// Open documents by URI.
    documents: HashMap<String, Document>,
    overlay: Overlay,
    /// For each root jigfile checked, the URIs its last check published to.
    published: HashMap<PathBuf, BTreeSet<String>>,
}

impl<W: Write> Server<W> {
    fn new(out: W) -> Self {
        Server {
            out,
            broken: false,
            initialized: false,
            shut_down: false,
            encoding: Encoding::Utf16,
            documents: HashMap::new(),
            overlay: Overlay::new(),
            published: HashMap::new(),
        }
    }

    /// Act on one message. `Some(code)` when the server is to exit.
    fn handle(&mut self, message: &Value) -> Option<i32> {
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id").cloned();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let Some(method) = method else {
            // A response to a request the server never makes.
            return None;
        };
        if let Some(id) = id {
            self.request(id, method, &params);
            return None;
        }
        match method {
            "exit" => return Some(if self.shut_down { 0 } else { 1 }),
            _ if !self.initialized || self.shut_down => {}
            "textDocument/didOpen" => {
                let document = &params["textDocument"];
                if let (Some(uri), Some(text)) = (document["uri"].as_str(), document["text"].as_str()) {
                    self.open(uri, text.to_string());
                }
            }
            "textDocument/didChange" => {
                let uri = params["textDocument"]["uri"].as_str();
                // Full sync: the last change holds the whole text.
                let text = params["contentChanges"].as_array().and_then(|c| c.last()).and_then(|c| c["text"].as_str());
                if let (Some(uri), Some(text)) = (uri, text) {
                    self.open(uri, text.to_string());
                }
            }
            "textDocument/didSave" => {
                if let Some(uri) = params["textDocument"]["uri"].as_str() {
                    self.check(uri);
                }
            }
            "textDocument/didClose" => {
                if let Some(uri) = params["textDocument"]["uri"].as_str() {
                    self.close(uri);
                }
            }
            _ => {}
        }
        None
    }

    fn request(&mut self, id: Value, method: &str, params: &Value) {
        match method {
            "initialize" => {
                self.encoding = negotiate(params);
                self.initialized = true;
                let encoding = match self.encoding {
                    Encoding::Utf8 => "utf-8",
                    Encoding::Utf16 => "utf-16",
                };
                let result = json!({
                    "capabilities": {
                        "positionEncoding": encoding,
                        "textDocumentSync": {
                            "openClose": true,
                            "change": 1,
                            "save": { "includeText": false },
                        },
                    },
                    "serverInfo": { "name": "jig", "version": env!("CARGO_PKG_VERSION") },
                });
                self.respond(id, Ok(result));
            }
            _ if !self.initialized => self.respond(id, Err((NOT_INITIALIZED, "the server is not initialized"))),
            _ if self.shut_down => self.respond(id, Err((INVALID_REQUEST, "the server has shut down"))),
            "shutdown" => {
                self.shut_down = true;
                self.respond(id, Ok(Value::Null));
            }
            _ => self.respond(id, Err((METHOD_NOT_FOUND, "jig --lsp only reports diagnostics"))),
        }
    }

    fn open(&mut self, uri: &str, text: String) {
        let Some(path) = uri_to_path(uri) else { return };
        self.overlay.insert(&path, text);
        self.documents.insert(uri.to_string(), Document { path });
        self.check(uri);
    }

    fn close(&mut self, uri: &str) {
        let Some(document) = self.documents.remove(uri) else { return };
        self.overlay.remove(&document.path);
        for uris in self.published.values_mut() {
            uris.remove(uri);
        }
        self.publish(uri, Vec::new());
        // What the others see of it is the disk's now.
        let others: Vec<String> = self.documents.keys().cloned().collect();
        let mut roots = BTreeSet::new();
        for other in others {
            if let Some(root) = self.documents.get(&other).map(|d| root_of(&d.path))
                && roots.insert(root)
            {
                self.check(&other);
            }
        }
    }

    /// Load the project `uri` belongs to and publish what it found, for
    /// every file it read.
    fn check(&mut self, uri: &str) {
        let Some(document) = self.documents.get(uri) else { return };
        let path = document.path.clone();
        let (root, sources, diagnostics) = load(&path, &self.overlay);

        let mut by_uri: HashMap<String, Vec<Value>> = HashMap::new();
        by_uri.insert(uri.to_string(), Vec::new());
        for (_, file) in sources.files() {
            by_uri.entry(path_to_uri(file.path())).or_default();
        }
        for diagnostic in &diagnostics {
            let target = match diagnostic.primary_span() {
                Some(span) => path_to_uri(sources.get(span.file).path()),
                None => uri.to_string(),
            };
            let converted = self.convert(diagnostic, &sources);
            by_uri.entry(target).or_default().push(converted);
        }
        // Files the last check of this root reached and this one did not.
        let reached: BTreeSet<String> = by_uri.keys().cloned().collect();
        let gone: Vec<String> =
            self.published.get(&root).map(|before| before.difference(&reached).cloned().collect()).unwrap_or_default();
        for uri in gone {
            self.publish(&uri, Vec::new());
        }
        let mut uris: Vec<_> = by_uri.into_iter().collect();
        uris.sort_by(|a, b| a.0.cmp(&b.0));
        for (uri, diagnostics) in uris {
            self.publish(&uri, diagnostics);
        }
        self.published.insert(root, reached);
    }

    fn convert(&self, diagnostic: &Diagnostic, sources: &SourceMap) -> Value {
        let range = |span: jig_model::Span| {
            let text = sources.get(span.file).text();
            json!({
                "start": position(text, span.start as usize, self.encoding),
                "end": position(text, span.end as usize, self.encoding),
            })
        };
        let mut message = diagnostic.message.clone();
        for note in &diagnostic.notes {
            message.push_str(&format!("\nnote: {note}"));
        }
        if let Some(help) = &diagnostic.help {
            message.push_str(&format!("\nhelp: {help}"));
        }
        let related: Vec<Value> = diagnostic
            .labels
            .iter()
            .skip(1)
            .map(|label| {
                json!({
                    "location": { "uri": path_to_uri(sources.get(label.span.file).path()), "range": range(label.span) },
                    "message": label.message,
                })
            })
            .collect();
        let mut out = json!({
            "range": match diagnostic.primary_span() {
                Some(span) => range(span),
                None => json!({ "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 0 } }),
            },
            "severity": match diagnostic.severity {
                Severity::Error => 1,
                Severity::Warning => 2,
            },
            "source": "jig",
            "message": message,
        });
        if !related.is_empty() {
            out["relatedInformation"] = Value::Array(related);
        }
        out
    }

    fn publish(&mut self, uri: &str, diagnostics: Vec<Value>) {
        self.send(&json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": { "uri": uri, "diagnostics": diagnostics },
        }));
    }

    fn respond(&mut self, id: Value, result: Result<Value, (i64, &str)>) {
        let message = match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, message)) => {
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
            }
        };
        self.send(&message);
    }

    fn send(&mut self, message: &Value) {
        let body = message.to_string();
        let written = write!(self.out, "Content-Length: {}\r\n\r\n{body}", body.len()).and_then(|()| self.out.flush());
        if written.is_err() {
            self.broken = true;
        }
    }
}

/// UTF-8 when the editor can count in it (jig's spans are bytes), else
/// UTF-16, which every editor must take.
fn negotiate(params: &Value) -> Encoding {
    let offered = params["capabilities"]["general"]["positionEncodings"].as_array();
    match offered {
        Some(offered) if offered.iter().any(|e| e == "utf-8") => Encoding::Utf8,
        _ => Encoding::Utf16,
    }
}

/// The root jigfile `path` is checked under: the nearest one above it, or
/// itself when it is one.
fn root_of(path: &Path) -> PathBuf {
    let is_root =
        path.file_name().and_then(|n| n.to_str()).is_some_and(|n| ["jigfile", "Jigfile", ".jigfile"].contains(&n));
    if is_root {
        return path.to_path_buf();
    }
    path.parent().and_then(find_jigfile).unwrap_or_else(|| path.to_path_buf())
}

/// Load the project of `path`: under its root when the root reaches it,
/// else as a root of its own. The root checked, the files read and what
/// loading found.
fn load(path: &Path, overlay: &Overlay) -> (PathBuf, SourceMap, Vec<Diagnostic>) {
    let root = root_of(path);
    let result = load_root(&root, overlay);
    if root == path || reaches(&result.1, path) {
        return (root, result.1, result.2);
    }
    let alone = load_root(path, overlay);
    (path.to_path_buf(), alone.1, alone.2)
}

fn load_root(root: &Path, overlay: &Overlay) -> (PathBuf, SourceMap, Vec<Diagnostic>) {
    match Project::load_overlaid(root, overlay) {
        Ok(project) => (root.to_path_buf(), project.sources().clone(), project.warnings().to_vec()),
        Err(error) => (root.to_path_buf(), error.sources, error.diagnostics),
    }
}

/// Whether loading read `path`.
fn reaches(sources: &SourceMap, path: &Path) -> bool {
    let wanted = canonical(path);
    sources.files().any(|(_, file)| canonical(file.path()) == wanted)
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// A byte offset of `text` as an LSP position.
fn position(text: &str, offset: usize, encoding: Encoding) -> Value {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let before = &text[..offset];
    let line = before.matches('\n').count();
    let start = before.rfind('\n').map_or(0, |i| i + 1);
    let column = &text[start..offset];
    let character = match encoding {
        Encoding::Utf8 => column.len(),
        Encoding::Utf16 => column.encode_utf16().count(),
    };
    json!({ "line": line, "character": character })
}

/// A `file:` URI's path; `None` for any other scheme.
fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    // `file://host/path` names a host; only the local one is served.
    let path = &rest[rest.find('/')?..];
    let bytes = path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(byte) = path.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            decoded.push(byte);
            i += 3;
            continue;
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    let decoded = String::from_utf8(decoded).ok()?;
    // `/C:/dir` on Windows.
    if cfg!(windows) && decoded.as_bytes().get(2) == Some(&b':') {
        return Some(PathBuf::from(&decoded[1..]));
    }
    Some(PathBuf::from(decoded))
}

/// `path` as a `file:` URI.
fn path_to_uri(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let mut uri = String::from("file://");
    if !text.starts_with('/') {
        uri.push('/');
    }
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => uri.push(byte as char),
            b':' if cfg!(windows) => uri.push(':'),
            _ => uri.push_str(&format!("%{byte:02X}")),
        }
    }
    uri
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_count_in_the_negotiated_encoding() {
        let text = "a\nxé😀z";
        let z = text.find('z').unwrap();
        assert_eq!(position(text, z, Encoding::Utf8), json!({ "line": 1, "character": 7 }));
        assert_eq!(position(text, z, Encoding::Utf16), json!({ "line": 1, "character": 4 }));
        assert_eq!(position(text, 0, Encoding::Utf16), json!({ "line": 0, "character": 0 }));
        assert_eq!(position(text, 999, Encoding::Utf8), json!({ "line": 1, "character": 8 }));
    }

    #[test]
    fn uris_and_paths_round_trip() {
        let path = Path::new("/home/a b/proj#1/jigfile");
        let uri = path_to_uri(path);
        assert_eq!(uri, "file:///home/a%20b/proj%231/jigfile");
        assert_eq!(uri_to_path(&uri).as_deref(), Some(path));
        assert_eq!(uri_to_path("untitled:Untitled-1"), None);
        assert_eq!(uri_to_path("file://localhost/x/y.jig").as_deref(), Some(Path::new("/x/y.jig")));
    }

    #[test]
    fn utf8_is_taken_only_when_offered() {
        let offered = json!({ "capabilities": { "general": { "positionEncodings": ["utf-16", "utf-8"] } } });
        assert!(negotiate(&offered) == Encoding::Utf8);
        assert!(negotiate(&json!({})) == Encoding::Utf16);
    }
}
