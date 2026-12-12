//! Runs in flight and recently finished: bounded event buffers, a bounded
//! history, and the server-sent-event stream that replays a run.

use axum::body::Bytes;
use futures_util::Stream as AsyncStream;
use jig_model::{CancelToken, ConfirmRequest, EventSink, RunEvent, StepId, StepStatus, Stream, Value};
use serde_json::json;
use std::collections::{BTreeMap, VecDeque};
use std::convert::Infallible;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::watch;

/// Resource bounds. The defaults suit an interactive local tool.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    /// Runs kept in the history (running ones are never evicted).
    pub max_runs: usize,
    /// Runs allowed in flight at once.
    pub max_running: usize,
    /// Stored (JSON-encoded) output bytes kept per run; older output is
    /// dropped beyond this.
    pub max_output_bytes: usize,
    /// How often watched files are checked for changes.
    pub poll_interval: Duration,
    /// Idle time after which a stream sends an SSE comment.
    pub keepalive: Duration,
    /// How long a `choices(...)` lookup may take.
    pub choices_timeout: Duration,
    /// `choices(...)` lookups allowed in flight at once.
    pub max_choices: usize,
    /// Open connections allowed at once; further ones wait to be accepted.
    pub max_connections: usize,
    /// Time a client has to send a request's headers, including the next
    /// request on an idle keep-alive connection.
    pub header_timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_runs: 100,
            max_running: 16,
            max_output_bytes: 4 << 20,
            poll_interval: Duration::from_secs(1),
            keepalive: Duration::from_secs(15),
            choices_timeout: Duration::from_secs(30),
            max_choices: 8,
            max_connections: 128,
            header_timeout: Duration::from_secs(5),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic while holding one of these locks cannot leave the data
    // inconsistent in a way that matters more than losing the server.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Entry {
    id: u64,
    json: String,
    /// For output events: raw output bytes and stored (JSON) bytes.
    output: Option<(usize, usize)>,
}

#[derive(Default)]
struct Buffer {
    entries: VecDeque<Entry>,
    next_id: u64,
    /// Stored size of the output entries kept.
    output_bytes: usize,
    /// Raw output bytes dropped so far.
    dropped_bytes: u64,
    /// Highest id of a dropped entry.
    dropped_upto: Option<u64>,
    /// Status and duration once `RunFinished` has been recorded.
    finished: Option<(StepStatus, u64)>,
}

pub(crate) struct Run {
    pub id: u64,
    pub recipe: Vec<String>,
    /// Supplied arguments with secrets redacted.
    pub args: BTreeMap<String, Value>,
    /// The equivalent CLI command, secrets redacted.
    pub command: String,
    pub started_at: u64,
    started: Instant,
    pub cancel: CancelToken,
    max_output: usize,
    buf: Mutex<Buffer>,
    /// Bumped after every push; streams wait on it.
    notify: watch::Sender<u64>,
}

impl Run {
    fn new(id: u64, recipe: Vec<String>, args: BTreeMap<String, Value>, command: String, max_output: usize) -> Self {
        let started_at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        Run {
            id,
            recipe,
            args,
            command,
            started_at,
            started: Instant::now(),
            cancel: CancelToken::new(),
            max_output: max_output.max(1),
            buf: Mutex::new(Buffer::default()),
            notify: watch::Sender::new(0),
        }
    }

    pub fn is_finished(&self) -> bool {
        lock(&self.buf).finished.is_some()
    }

    /// Final status, if finished.
    pub fn status(&self) -> Option<StepStatus> {
        lock(&self.buf).finished.as_ref().map(|(s, _)| s.clone())
    }

    /// Run time: final once finished, elapsed so far otherwise.
    pub fn duration_ms(&self) -> u64 {
        match &lock(&self.buf).finished {
            Some((_, d)) => *d,
            None => self.started.elapsed().as_millis() as u64,
        }
    }

    /// Record an event. Anything after `RunFinished` is ignored.
    pub fn push(&self, mut event: RunEvent) {
        let mut buf = lock(&self.buf);
        if buf.finished.is_some() {
            return;
        }
        if let RunEvent::RunFinished { status, duration_ms } = &event {
            buf.finished = Some((status.clone(), *duration_ms));
        }
        let mut json = serde_json::to_string(&event).unwrap_or_default();
        let mut output = None;
        if let RunEvent::Output { data, .. } = &mut event {
            // The cap is on the stored (escaped) size, which can be up to six
            // times the raw size. A single chunk larger than the cap keeps
            // only its end, small enough to fit even if fully escaped.
            if json.len() > self.max_output {
                let keep = self.max_output.saturating_sub(128) / 6;
                let mut cut = data.len().saturating_sub(keep);
                while !data.is_char_boundary(cut) {
                    cut += 1;
                }
                buf.dropped_bytes += cut as u64;
                data.drain(..cut);
                json = serde_json::to_string(&event).unwrap_or_default();
            }
            if let RunEvent::Output { data, .. } = &event {
                output = Some((data.len(), json.len()));
            }
        }
        self.push_json(buf, json, output);
    }

    /// Record a server-side note (not a `RunEvent`), e.g. a confirmation.
    fn push_note(&self, note: serde_json::Value) {
        let buf = lock(&self.buf);
        if buf.finished.is_none() {
            self.push_json(buf, note.to_string(), None);
        }
    }

    fn push_json(&self, mut buf: MutexGuard<'_, Buffer>, json: String, output: Option<(usize, usize)>) {
        let id = buf.next_id;
        buf.next_id += 1;
        buf.entries.push_back(Entry { id, json, output });
        if let Some((_, stored)) = output {
            buf.output_bytes += stored;
        }
        // Drop the oldest output (keeping step headers and statuses) until
        // the run fits its cap again.
        while buf.output_bytes > self.max_output {
            let Some(i) = buf.entries.iter().position(|e| e.output.is_some()) else { break };
            let Some(e) = buf.entries.remove(i) else { break };
            let (raw, stored) = e.output.unwrap_or((0, 0));
            buf.output_bytes -= stored;
            buf.dropped_bytes += raw as u64;
            buf.dropped_upto = Some(buf.dropped_upto.map_or(e.id, |d| d.max(e.id)));
        }
        drop(buf);
        self.notify.send_modify(|n| *n += 1);
    }

    /// Record `RunFinished` with `status` unless the backend already did.
    pub fn finish(&self, status: StepStatus) {
        if !self.is_finished() {
            let duration_ms = self.started.elapsed().as_millis() as u64;
            self.push(RunEvent::RunFinished { status, duration_ms });
        }
    }

    /// SSE text for the entries from id `next` on; advances `next`. Sets
    /// `done` once the final event has been written.
    fn read_from(&self, next: &mut u64, marked: &mut Option<u64>, done: &mut bool) -> String {
        let buf = lock(&self.buf);
        let mut out = String::new();
        if let Some(upto) = buf.dropped_upto
            && *next <= upto
            && marked.is_none_or(|m| m < upto)
        {
            let note = json!({ "type": "output_truncated", "dropped_bytes": buf.dropped_bytes });
            let _ = write!(out, "data: {note}\n\n");
            *marked = Some(upto);
        }
        let start = buf.entries.partition_point(|e| e.id < *next);
        for e in buf.entries.range(start..) {
            let _ = write!(out, "id: {}\ndata: {}\n\n", e.id, e.json);
            *next = e.id + 1;
        }
        if buf.finished.is_some() && *next >= buf.next_id {
            *done = true;
        }
        out
    }

    /// A server-sent-event stream replaying this run from event `from`,
    /// following it live and ending after `run_finished`.
    pub fn stream(
        self: Arc<Self>,
        from: u64,
        keepalive: Duration,
    ) -> impl AsyncStream<Item = Result<Bytes, Infallible>> {
        struct Cursor {
            run: Arc<Run>,
            next: u64,
            marked: Option<u64>,
            done: bool,
            rx: watch::Receiver<u64>,
            keepalive: Duration,
        }
        let rx = self.notify.subscribe();
        let cursor = Cursor { run: self, next: from, marked: None, done: false, rx, keepalive };
        futures_util::stream::unfold(cursor, |mut c| async move {
            loop {
                if c.done {
                    return None;
                }
                // Mark the current version seen before reading, so a push
                // that lands after the read still wakes us.
                c.rx.borrow_and_update();
                let chunk = c.run.read_from(&mut c.next, &mut c.marked, &mut c.done);
                if !chunk.is_empty() {
                    return Some((Ok(Bytes::from(chunk)), c));
                }
                if c.done {
                    return None;
                }
                match tokio::time::timeout(c.keepalive, c.rx.changed()).await {
                    Ok(Ok(())) => continue,
                    Ok(Err(_)) => return None,
                    Err(_) => return Some((Ok(Bytes::from_static(b": keepalive\n\n")), c)),
                }
            }
        })
    }

    /// The history-list form of this run.
    pub fn summary(&self) -> serde_json::Value {
        json!({
            "id": self.id.to_string(),
            "recipe": self.recipe,
            "args": self.args,
            "command": self.command,
            "status": self.status(),
            "running": !self.is_finished(),
            "started_at": self.started_at,
            "duration_ms": self.duration_ms(),
        })
    }
}

/// Replaces supplied secret values in output with [`REDACTED`], also when
/// a value is split across consecutive chunks of the same stream.
///
/// To catch a split value it holds back the last `longest secret - 1` bytes
/// of each chunk (none when the chunk ends a line and no secret contains a
/// newline) and emits them with the next chunk. Anything else that arrives
/// (another stream's output, a step or run event) flushes the held bytes
/// first, so the order of everything is kept.
///
/// [`REDACTED`]: crate::command::REDACTED
pub(crate) struct Scrubber {
    /// Longest first, so a secret containing another is replaced whole.
    secrets: Vec<String>,
    hold: usize,
    newline_safe: bool,
    pending: Option<(StepId, Stream, String)>,
}

impl Scrubber {
    pub fn new(secrets: Vec<String>) -> Self {
        let mut secrets: Vec<String> = secrets.into_iter().filter(|s| !s.is_empty()).collect();
        secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
        secrets.dedup();
        let hold = secrets.first().map_or(0, |s| s.len() - 1);
        let newline_safe = !secrets.iter().any(|s| s.contains('\n'));
        Scrubber { secrets, hold, newline_safe, pending: None }
    }

    fn replace(&self, mut text: String) -> String {
        for s in &self.secrets {
            if text.contains(s.as_str()) {
                text = text.replace(s.as_str(), crate::command::REDACTED);
            }
        }
        text
    }

    /// The held bytes, if any, as an output event.
    pub fn flush(&mut self) -> Option<RunEvent> {
        let (step, stream, data) = self.pending.take()?;
        Some(RunEvent::Output { step, stream, data })
    }

    /// Scrub one chunk; returns the events that can be emitted now.
    pub fn output(&mut self, step: StepId, stream: Stream, data: String) -> Vec<RunEvent> {
        if self.secrets.is_empty() {
            return vec![RunEvent::Output { step, stream, data }];
        }
        let mut out = Vec::new();
        let text = match self.pending.take() {
            Some((s, st, held)) if s == step && st == stream => held + &data,
            other => {
                self.pending = other;
                out.extend(self.flush());
                data
            }
        };
        let mut text = self.replace(text);
        // Any unfinished secret is a suffix shorter than the longest one.
        let mut cut = text.len().saturating_sub(self.hold);
        if self.newline_safe
            && let Some(nl) = text.rfind('\n')
        {
            cut = cut.max(nl + 1);
        }
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        let held = text.split_off(cut);
        if !text.is_empty() {
            out.push(RunEvent::Output { step, stream, data: text });
        }
        if !held.is_empty() {
            self.pending = Some((step, stream, held));
        }
        out
    }
}

/// The sink handed to `Backend::run`.
pub(crate) struct RunSink {
    pub run: Arc<Run>,
    pub confirmed: bool,
    pub scrubber: Scrubber,
}

impl RunSink {
    fn flush(&mut self) {
        if let Some(event) = self.scrubber.flush() {
            self.run.push(event);
        }
    }
}

impl Drop for RunSink {
    fn drop(&mut self) {
        self.flush();
    }
}

impl EventSink for RunSink {
    fn event(&mut self, event: RunEvent) {
        match event {
            RunEvent::Output { step, stream, data } => {
                for e in self.scrubber.output(step, stream, data) {
                    self.run.push(e);
                }
            }
            other => {
                self.flush();
                self.run.push(other);
            }
        }
    }

    fn confirm(&mut self, request: &ConfirmRequest) -> bool {
        self.flush();
        self.run.push_note(json!({
            "type": "confirm",
            "recipe": request.recipe,
            "message": request.message,
            "answer": self.confirmed,
        }));
        self.confirmed
    }
}

#[derive(Debug)]
pub(crate) struct TooManyRuns;

/// All runs the server knows about, oldest first.
#[derive(Default)]
pub(crate) struct RunTable {
    inner: Mutex<(u64, BTreeMap<u64, Arc<Run>>)>,
}

impl RunTable {
    pub fn create(
        &self,
        recipe: Vec<String>,
        args: BTreeMap<String, Value>,
        command: String,
        limits: &Limits,
    ) -> Result<Arc<Run>, TooManyRuns> {
        let mut guard = lock(&self.inner);
        let (next_id, runs) = &mut *guard;
        if runs.values().filter(|r| !r.is_finished()).count() >= limits.max_running {
            return Err(TooManyRuns);
        }
        *next_id += 1;
        let run = Arc::new(Run::new(*next_id, recipe, args, command, limits.max_output_bytes));
        runs.insert(*next_id, run.clone());
        while runs.len() > limits.max_runs {
            let Some(oldest) = runs.values().find(|r| r.is_finished()).map(|r| r.id) else { break };
            runs.remove(&oldest);
        }
        Ok(run)
    }

    pub fn get(&self, id: &str) -> Option<Arc<Run>> {
        let id: u64 = id.parse().ok()?;
        lock(&self.inner).1.get(&id).cloned()
    }

    /// Newest first.
    pub fn list(&self) -> Vec<Arc<Run>> {
        lock(&self.inner).1.values().rev().cloned().collect()
    }

    pub fn cancel_all(&self) {
        for run in lock(&self.inner).1.values() {
            run.cancel.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(events: &[RunEvent]) -> Vec<(u32, Stream, String)> {
        events
            .iter()
            .map(|e| match e {
                RunEvent::Output { step, stream, data } => (step.0, *stream, data.clone()),
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    }

    /// Feed `chunks` of stdout, flush, and return what came out.
    fn scrub(secrets: &[&str], chunks: &[&str]) -> Vec<String> {
        let mut s = Scrubber::new(secrets.iter().map(|s| s.to_string()).collect());
        let mut out = Vec::new();
        for c in chunks {
            out.extend(s.output(StepId(0), Stream::Stdout, c.to_string()));
        }
        out.extend(s.flush());
        data(&out).into_iter().map(|(_, _, d)| d).collect()
    }

    #[test]
    fn scrubs_secrets_split_at_every_point() {
        let secret = "hunter2-é-secret";
        let text = format!("ab {secret} cd\nxé {secret}{secret} hunt\nhunter2-é-secre");
        let expected = text.replace(secret, "••••");
        let cuts: Vec<usize> = (0..=text.len()).filter(|&i| text.is_char_boundary(i)).collect();
        for &i in &cuts {
            for &j in cuts.iter().filter(|&&j| j >= i) {
                let chunks = [&text[..i], &text[i..j], &text[j..]];
                let out = scrub(&[secret, "x"], &chunks);
                assert_eq!(out.concat(), expected.replace('x', "••••"), "split at {i}, {j}");
                assert!(out.iter().all(|d| !d.contains(secret) && !d.is_empty()));
            }
        }
    }

    #[test]
    fn straddling_a_large_read_is_caught() {
        let big = "y".repeat(8188);
        let out = scrub(&["s3cr3t-token"], &[&format!("{big}s3cr3t-"), "token\n"]);
        assert_eq!(out.concat(), format!("{big}••••\n"));
    }

    #[test]
    fn complete_lines_are_not_held_back() {
        let mut s = Scrubber::new(vec!["s3cr3t-token".into()]);
        let out = s.output(StepId(0), Stream::Stdout, "a line\n".into());
        assert_eq!(data(&out), [(0, Stream::Stdout, "a line\n".to_string())]);
        assert!(s.flush().is_none());
        // Without secrets nothing is ever held back.
        let mut s = Scrubber::new(vec![String::new()]);
        assert_eq!(data(&s.output(StepId(0), Stream::Stdout, "partial".into())).len(), 1);
    }

    #[test]
    fn ordering_is_kept_across_streams_and_events() {
        let run = Arc::new(Run::new(1, vec!["x".into()], BTreeMap::new(), "jig x".into(), 1 << 20));
        let mut sink = RunSink { run: run.clone(), confirmed: false, scrubber: Scrubber::new(vec!["s3cr3t".into()]) };
        sink.event(RunEvent::StepStarted {
            step: StepId(0),
            recipe: vec!["x".into()],
            script: String::new(),
            values: Vec::new(),
        });
        sink.event(RunEvent::Output { step: StepId(0), stream: Stream::Stdout, data: "out s3c".into() });
        sink.event(RunEvent::Output { step: StepId(0), stream: Stream::Stderr, data: "err\n".into() });
        sink.event(RunEvent::Output { step: StepId(0), stream: Stream::Stdout, data: "r3t".into() });
        sink.event(RunEvent::StepFinished { step: StepId(0), status: StepStatus::Success, duration_ms: 1 });
        sink.event(RunEvent::Output { step: StepId(1), stream: Stream::Stdout, data: "tail".into() });
        drop(sink); // flushes what is still held
        run.finish(StepStatus::Success);
        let (mut next, mut marked, mut done) = (0, None, false);
        let sse = run.read_from(&mut next, &mut marked, &mut done);
        let events: Vec<serde_json::Value> =
            sse.lines().filter_map(|l| l.strip_prefix("data: ")).map(|l| serde_json::from_str(l).unwrap()).collect();
        let summary: Vec<String> = events
            .iter()
            .map(|e| format!("{}:{}", e["type"].as_str().unwrap(), e["data"].as_str().unwrap_or("")))
            .collect();
        // The last five bytes of "out s3c" wait for more stdout; stderr output
        // arriving first flushes them, so order is kept (a secret split by
        // another stream's output is not caught).
        let expected = [
            "step_started:",
            "output:ou",
            "output:t s3c",
            "output:err\n",
            "output:r3t",
            "step_finished:",
            "output:tail",
            "run_finished:",
        ];
        assert_eq!(summary, expected.map(String::from));
        assert!(done);
    }

    #[test]
    fn cap_is_on_stored_size() {
        let run = Run::new(1, vec!["x".into()], BTreeMap::new(), "jig x".into(), 10_000);
        // Control bytes are stored as six-byte escapes.
        for _ in 0..20 {
            run.push(RunEvent::Output { step: StepId(0), stream: Stream::Stdout, data: "\u{1}".repeat(1000) });
        }
        run.push(RunEvent::Output { step: StepId(0), stream: Stream::Stdout, data: "\u{2}".repeat(100_000) });
        let buf = lock(&run.buf);
        let stored: usize = buf.entries.iter().map(|e| e.json.len()).sum();
        assert!(stored <= 10_000, "{stored}");
        assert_eq!(buf.output_bytes, stored);
        assert!(buf.dropped_bytes > 100_000);
    }
}
