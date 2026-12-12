//! The terminal [`EventSink`]: step headers, traced scripts, the confirm
//! prompt and failure messages, all written to stderr.

use crate::RunFlags;
use crate::error::markup;
use crate::style::{Context, Role, Styling};
use crate::text::Rich;
use jig_model::{CancelToken, ConfirmRequest, EventSink, RunEvent, ScriptValue, StepId, StepStatus, Stream};
use std::collections::HashMap;
use std::io::{BufRead, IsTerminal, Write};

/// Where the answer to a `[confirm]` prompt comes from.
pub enum ConfirmInput {
    /// The process's stdin, if it is a terminal; otherwise the prompt is
    /// declined with a message saying to pass `--yes`.
    Stdin,
    /// Never prompt; decline with the same message.
    NotInteractive,
    /// Read the answer from this reader (for tests and embedding).
    Reader(Box<dyn BufRead + Send>),
}

/// Prints run progress for a person at a terminal.
///
/// Everything goes to the writer (stderr by default) so that a recipe's
/// stdout stays clean. `quiet` drops the step headers but never errors.
pub struct TerminalSink<W: Write + Send = std::io::Stderr> {
    out: W,
    style: Styling,
    flags: RunFlags,
    unicode: bool,
    input: ConfirmInput,
    /// Display names of the steps seen so far.
    steps: HashMap<StepId, String>,
    /// A failure has been printed, so `RunFinished` need not repeat it.
    reported: bool,
    /// A confirmation was declined; the engine's report of that is not news.
    declined: bool,
    /// Set when the run is being cancelled (a signal, say): stop waiting
    /// for an answer.
    cancel: Option<CancelToken>,
}

/// How often a waiting prompt looks at its cancel token, in milliseconds.
const CANCEL_POLL_MS: i32 = 100;

/// Wait until `ready` says there is input. Gives up, returning false, as
/// soon as `cancel` is cancelled.
fn wait_for_input(mut ready: impl FnMut() -> bool, cancel: Option<&CancelToken>) -> bool {
    loop {
        if cancel.is_some_and(CancelToken::is_cancelled) {
            return false;
        }
        if ready() {
            return true;
        }
    }
}

impl TerminalSink<std::io::Stderr> {
    /// A sink that writes to stderr and prompts on the terminal.
    pub fn new(ctx: &Context, flags: RunFlags) -> Self {
        TerminalSink::with_writer(std::io::stderr(), ctx, flags).confirm_input(ConfirmInput::Stdin)
    }
}

impl<W: Write + Send> TerminalSink<W> {
    /// A sink that writes to `out`, styled like stderr. It does not prompt
    /// unless given a [`ConfirmInput`].
    pub fn with_writer(out: W, ctx: &Context, flags: RunFlags) -> Self {
        TerminalSink {
            out,
            style: ctx.err,
            flags,
            unicode: ctx.unicode,
            input: ConfirmInput::NotInteractive,
            steps: HashMap::new(),
            reported: false,
            declined: false,
            cancel: None,
        }
    }

    pub fn confirm_input(mut self, input: ConfirmInput) -> Self {
        self.input = input;
        self
    }

    /// Stop waiting at a `[confirm]` prompt when `token` is cancelled. The
    /// confirmation then counts as declined, and nothing more is printed:
    /// whoever cancelled reports that.
    pub fn cancel(mut self, token: CancelToken) -> Self {
        self.cancel = Some(token);
        self
    }

    pub fn into_writer(self) -> W {
        self.out
    }

    fn line(&mut self, line: &Rich) {
        // A closed stderr is not worth failing a run over.
        let _ = writeln!(self.out, "{}", line.render(self.style));
    }

    /// `error: message`. A message may run over several lines.
    fn error(&mut self, message: &str) {
        for (i, text) in message.trim_end_matches('\n').split('\n').enumerate() {
            let mut line = if i == 0 { Rich::of(Role::Error, "error:").with(Role::Plain, " ") } else { Rich::new() };
            line.append(markup(text.trim_end_matches('\r'), Role::Bold));
            self.line(&line);
        }
        self.reported = true;
    }

    fn step_started(&mut self, step: StepId, recipe: &[String], script: &str, values: &[ScriptValue]) {
        let name = recipe.join(" ");
        let show_script = (self.flags.trace || self.flags.dry_run) && !script.trim().is_empty();
        if !self.flags.quiet {
            let marker = if self.unicode { "▸" } else { ">" };
            let mut header = Rich::of(Role::Marker, marker).with(Role::Plain, " ").with(Role::Bold, name.as_str());
            if self.flags.dry_run {
                header.push(Role::Dim, " (dry run)");
            }
            self.line(&header);
        }
        if show_script {
            let indent = if self.flags.quiet { "" } else { "  " };
            for text in script.trim_end().lines() {
                let line = if text.is_empty() { Rich::new() } else { Rich::plain(indent).with(Role::Dim, text) };
                self.line(&line);
            }
            // The script reads interpolated values from its environment;
            // list them so the reader sees what each reference stands for.
            // With `--quiet` the output is only the script, so they go in
            // comments and the whole stays a valid script.
            if !values.is_empty() {
                let (label, item) = if self.flags.quiet { ("# with:", "#   ") } else { ("  with:", "    ") };
                self.line(&Rich::of(Role::Dim, label));
                for value in values {
                    let text = format!("{}={}", value.name, crate::prompt::shell_word(&value.value));
                    self.line(&Rich::plain(item).with(Role::Dim, text));
                }
            }
        }
        self.steps.insert(step, name);
    }

    fn step_finished(&mut self, step: StepId, status: &StepStatus) {
        let name = self.steps.get(&step).cloned().unwrap_or_default();
        let recipe = if name.is_empty() { "recipe".to_string() } else { format!("recipe `{name}`") };
        if self.declined && matches!(status, StepStatus::Error { .. } | StepStatus::Cancelled) {
            return;
        }
        let message = match status {
            StepStatus::Success => return,
            StepStatus::Failed { code } => format!("{recipe} failed with exit code {code}"),
            StepStatus::Signaled { signal } => format!("{recipe} was terminated by {}", signal_name(*signal)),
            StepStatus::Cancelled => format!("{recipe} was cancelled"),
            StepStatus::Error { message } => format!("{recipe} could not run: {message}"),
        };
        self.error(&message);
    }

    fn run_finished(&mut self, status: &StepStatus) {
        if self.reported {
            return;
        }
        let message = match status {
            StepStatus::Success => return,
            StepStatus::Failed { code } => format!("the run failed with exit code {code}"),
            StepStatus::Signaled { signal } => format!("the run was terminated by {}", signal_name(*signal)),
            StepStatus::Cancelled => "the run was cancelled".to_string(),
            StepStatus::Error { message } => message.clone(),
        };
        self.error(&message);
    }

    fn decline_without_asking(&mut self, name: &str) -> bool {
        self.error(&format!("recipe `{name}` asks for confirmation, but stdin is not a terminal"));
        let tip = Rich::plain("  ").with(Role::Tip, "tip:").with(Role::Plain, " ");
        let mut line = tip;
        line.append(markup("pass `--yes` (or `-y`) before the recipe name to answer yes in advance", Role::Literal));
        let _ = writeln!(self.out);
        self.line(&line);
        false
    }

    /// The answer was no: say what that means, since the exit status alone
    /// would not. Always returns false.
    fn declined(&mut self, name: &str) -> bool {
        self.line(&Rich::of(Role::Dim, format!("recipe `{name}` was not run")));
        false
    }

    fn is_cancelled(&self) -> bool {
        self.cancel.as_ref().is_some_and(CancelToken::is_cancelled)
    }

    /// Print the question and wait for a line from `input`. `ready` says
    /// whether a line can be read without blocking; while it cannot, the
    /// cancel token is watched. `None` means the wait was cancelled.
    fn ask(&mut self, message: &str, input: &mut dyn BufRead, ready: impl FnMut() -> bool) -> Option<bool> {
        let prompt =
            Rich::of(Role::Bold, message).with(Role::Plain, " ").with(Role::Dim, "[y/N]").with(Role::Plain, " ");
        let _ = write!(self.out, "{}", prompt.render(self.style));
        let _ = self.out.flush();
        if !wait_for_input(ready, self.cancel.as_ref()) {
            // Leave the prompt's line; say nothing else.
            let _ = writeln!(self.out);
            return None;
        }
        let mut answer = String::new();
        match input.read_line(&mut answer) {
            Ok(n) if n > 0 && answer.ends_with('\n') => {}
            // End of input: finish the prompt's line.
            _ => {
                let _ = writeln!(self.out);
            }
        }
        Some(matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes"))
    }
}

impl<W: Write + Send> EventSink for TerminalSink<W> {
    fn event(&mut self, event: RunEvent) {
        match event {
            RunEvent::StepStarted { step, recipe, script, values } => {
                self.step_started(step, &recipe, &script, &values)
            }
            RunEvent::Output { stream, data, .. } => match stream {
                // Only seen when the engine captures stdio; pass it through.
                Stream::Stdout => {
                    let mut stdout = std::io::stdout().lock();
                    let _ = stdout.write_all(data.as_bytes());
                    let _ = stdout.flush();
                }
                Stream::Stderr => {
                    let _ = self.out.write_all(data.as_bytes());
                }
            },
            RunEvent::StepFinished { step, status, .. } => self.step_finished(step, &status),
            RunEvent::RunFinished { status, .. } => self.run_finished(&status),
        }
        let _ = self.out.flush();
    }

    fn confirm(&mut self, request: &ConfirmRequest) -> bool {
        if self.flags.yes {
            return true;
        }
        if self.is_cancelled() {
            // Already on the way out: do not start a conversation.
            self.reported = true;
            self.declined = true;
            return false;
        }
        let name = request.recipe.join(" ");
        let message = match request.message.trim() {
            "" => format!("Run `{name}`?"),
            message => message.to_string(),
        };
        let confirmed = match std::mem::replace(&mut self.input, ConfirmInput::NotInteractive) {
            ConfirmInput::NotInteractive => self.decline_without_asking(&name),
            ConfirmInput::Stdin => {
                self.input = ConfirmInput::Stdin;
                let stdin = std::io::stdin();
                if stdin.is_terminal() {
                    // Poll rather than block in the read, so that a cancelled
                    // run does not sit at the prompt until a key is pressed.
                    match self.ask(&message, &mut stdin.lock(), || crate::term::stdin_ready(CANCEL_POLL_MS)) {
                        Some(yes) => yes || self.declined(&name),
                        None => false,
                    }
                } else {
                    self.decline_without_asking(&name)
                }
            }
            ConfirmInput::Reader(mut reader) => {
                let answer = self.ask(&message, &mut reader, || true);
                self.input = ConfirmInput::Reader(reader);
                match answer {
                    Some(yes) => yes || self.declined(&name),
                    None => false,
                }
            }
        };
        if !confirmed {
            // The person said no (or was told why not) and has been told the
            // consequence; the engine's closing status adds nothing.
            self.reported = true;
            self.declined = true;
        }
        let _ = self.out.flush();
        confirmed
    }
}

/// `signal 15 (SIGTERM)`. Only the numbers that mean the same on every
/// Unix are named.
fn signal_name(signal: i32) -> String {
    let name = match signal {
        1 => "SIGHUP",
        2 => "SIGINT",
        3 => "SIGQUIT",
        4 => "SIGILL",
        5 => "SIGTRAP",
        6 => "SIGABRT",
        8 => "SIGFPE",
        9 => "SIGKILL",
        11 => "SIGSEGV",
        13 => "SIGPIPE",
        14 => "SIGALRM",
        15 => "SIGTERM",
        _ => return format!("signal {signal}"),
    };
    format!("signal {signal} ({name})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_ends_when_input_arrives_or_the_run_is_cancelled() {
        // Input after three polls.
        let mut polls = 0;
        let arrives = || {
            polls += 1;
            polls == 3
        };
        assert!(wait_for_input(arrives, None));
        assert_eq!(polls, 3);
        // Cancelled during the second poll: noticed before a third.
        let token = CancelToken::new();
        let mut polls = 0;
        let never = || {
            polls += 1;
            if polls == 2 {
                token.cancel();
            }
            false
        };
        assert!(!wait_for_input(never, Some(&token)));
        assert_eq!(polls, 2);
        // Already cancelled: input is not even looked at.
        assert!(!wait_for_input(|| panic!("polled"), Some(&token)));
        // A token that is never cancelled changes nothing.
        assert!(wait_for_input(|| true, Some(&CancelToken::new())));
    }
}
