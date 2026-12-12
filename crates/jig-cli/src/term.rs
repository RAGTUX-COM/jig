//! The terminal as the interactive prompts see it: keys in, frames out.
//!
//! Widgets never touch the terminal. They are given [`Key`]s and produce
//! [`Frame`]s, and a [`Console`] connects the two to something real
//! ([`TtyConsole`], raw mode on stdin, drawing on stderr) or to a script
//! in tests.

use crate::style::Styling;
use crate::text::Rich;

/// One key press, already decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Key {
    Char(char),
    Enter,
    Esc,
    Backspace,
    Delete,
    Tab,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    /// Ctrl plus a letter, lower-case.
    Ctrl(char),
    /// The terminal changed size; redraw.
    Resize,
    /// Input is closed.
    Eof,
    /// A key or sequence the prompts have no use for.
    Unknown,
}

impl Key {
    /// Esc, Ctrl-C, Ctrl-D or end of input: give up on the prompt.
    pub fn cancels(self) -> bool {
        matches!(self, Key::Esc | Key::Ctrl('c') | Key::Ctrl('d') | Key::Eof)
    }
}

/// Decode the key that starts with byte `first`. `next` yields the bytes
/// that follow, or `None` when nothing more arrives promptly, which is how
/// a lone Esc is told apart from the start of an escape sequence.
pub(crate) fn decode_key(first: u8, next: &mut dyn FnMut() -> Option<u8>) -> Key {
    match first {
        b'\r' | b'\n' => Key::Enter,
        b'\t' => Key::Tab,
        0x7f | 0x08 => Key::Backspace,
        0x1b => match next() {
            None | Some(0x1b) => Key::Esc,
            Some(b'[') => decode_csi(next),
            Some(b'O') => match next() {
                Some(b'A') => Key::Up,
                Some(b'B') => Key::Down,
                Some(b'C') => Key::Right,
                Some(b'D') => Key::Left,
                Some(b'H') => Key::Home,
                Some(b'F') => Key::End,
                _ => Key::Unknown,
            },
            // Alt plus a key.
            Some(_) => Key::Unknown,
        },
        0x01..=0x1a => Key::Ctrl((first - 1 + b'a') as char),
        0x00 | 0x1c..=0x1f => Key::Unknown,
        _ => decode_utf8(first, next),
    }
}

/// The rest of `ESC [ params final`.
fn decode_csi(next: &mut dyn FnMut() -> Option<u8>) -> Key {
    let mut params = String::new();
    let last = loop {
        match next() {
            // Parameter and intermediate bytes.
            Some(byte @ 0x20..=0x3f) => params.push(byte as char),
            Some(byte) => break byte,
            None => return Key::Unknown,
        }
        if params.len() > 16 {
            return Key::Unknown;
        }
    };
    match last {
        b'A' => Key::Up,
        b'B' => Key::Down,
        b'C' => Key::Right,
        b'D' => Key::Left,
        b'H' => Key::Home,
        b'F' => Key::End,
        b'~' => match params.split(';').next().unwrap_or("") {
            "1" | "7" => Key::Home,
            "4" | "8" => Key::End,
            "3" => Key::Delete,
            "5" => Key::PageUp,
            "6" => Key::PageDown,
            _ => Key::Unknown,
        },
        _ => Key::Unknown,
    }
}

fn decode_utf8(first: u8, next: &mut dyn FnMut() -> Option<u8>) -> Key {
    let len = match first {
        0x20..=0x7e => return Key::Char(first as char),
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return Key::Unknown,
    };
    let mut bytes = [first, 0, 0, 0];
    for slot in bytes.iter_mut().take(len).skip(1) {
        match next() {
            Some(byte) => *slot = byte,
            None => return Key::Unknown,
        }
    }
    match std::str::from_utf8(&bytes[..len]).ok().and_then(|s| s.chars().next()) {
        Some(c) if !c.is_control() => Key::Char(c),
        _ => Key::Unknown,
    }
}

/// What a widget wants on screen: its lines, and where the text cursor
/// goes (line, column), if it should be visible at all.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Frame {
    pub lines: Vec<Rich>,
    pub cursor: Option<(usize, usize)>,
}

/// Where prompts read keys and draw.
pub(crate) trait Console {
    /// Columns and rows.
    fn size(&self) -> (usize, usize);
    /// Block until a key arrives.
    fn read_key(&mut self) -> Key;
    /// Replace the live region (the previous frame) with `frame`.
    fn draw(&mut self, frame: &Frame);
    /// Erase the live region and print `lines` permanently in its place.
    fn commit(&mut self, lines: &[Rich]);
}

/// Produces the escape sequences that redraw a live region in place,
/// below whatever is already on the terminal, without an alternate screen.
#[derive(Debug, Default)]
pub(crate) struct Painter {
    /// The row of the live region the cursor was left on.
    cursor_row: usize,
}

const HIDE_CURSOR: &str = "\x1b[?25l";
const SHOW_CURSOR: &str = "\x1b[?25h";
const CLEAR_BELOW: &str = "\x1b[J";

impl Painter {
    /// Move to the top-left of the live region and clear it.
    fn erase(&mut self, out: &mut String) {
        if self.cursor_row > 0 {
            out.push_str(&format!("\x1b[{}A", self.cursor_row));
        }
        out.push('\r');
        out.push_str(CLEAR_BELOW);
        self.cursor_row = 0;
    }

    /// Lines are cut to one column less than the terminal so that none can
    /// wrap, which would throw the row arithmetic off.
    pub fn draw(&mut self, frame: &Frame, width: usize, st: Styling) -> String {
        let mut out = String::new();
        self.erase(&mut out);
        for (i, line) in frame.lines.iter().enumerate() {
            if i > 0 {
                out.push_str("\r\n");
            }
            line.clip(width.saturating_sub(1)).render_into(&mut out, st);
        }
        let last = frame.lines.len().saturating_sub(1);
        match frame.cursor {
            Some((row, col)) => {
                let row = row.min(last);
                if last > row {
                    out.push_str(&format!("\x1b[{}A", last - row));
                }
                out.push('\r');
                let col = col.min(width.saturating_sub(1));
                if col > 0 {
                    out.push_str(&format!("\x1b[{col}C"));
                }
                out.push_str(SHOW_CURSOR);
                self.cursor_row = row;
            }
            None => {
                out.push_str(HIDE_CURSOR);
                self.cursor_row = last;
            }
        }
        out
    }

    /// Permanent lines are not cut: they are never redrawn, so the terminal
    /// may wrap them, and a command line shown for copying must be whole.
    pub fn commit(&mut self, lines: &[Rich], st: Styling) -> String {
        let mut out = String::new();
        self.erase(&mut out);
        for line in lines {
            line.render_into(&mut out, st);
            out.push_str("\r\n");
        }
        out.push_str(SHOW_CURSOR);
        out
    }
}

#[cfg(unix)]
pub(crate) use tty::{TtyConsole, stdin_ready};

/// Whether stdin has something to read, waiting at most `timeout_ms`.
/// Without a way to wait, say yes and let the read block.
#[cfg(not(unix))]
pub(crate) fn stdin_ready(_timeout_ms: i32) -> bool {
    true
}

#[cfg(unix)]
mod tty {
    use super::{Console, Frame, Key, Painter, SHOW_CURSOR, decode_key};
    use crate::style::Styling;
    use crate::text::Rich;
    use std::io::Write;
    use std::mem::MaybeUninit;
    use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

    /// The signals that end the process by default and that someone may
    /// send while a prompt is up. (In raw mode the keyboard cannot: Ctrl-C
    /// arrives as a byte.)
    const SIGNALS: [libc::c_int; 4] = [libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT, libc::SIGINT];

    /// The terminal settings to put back if one of [`SIGNALS`] arrives
    /// while raw mode is on. Allocated once and never freed, so that the
    /// handler can never see a dangling pointer.
    static SAVED: AtomicPtr<libc::termios> = AtomicPtr::new(std::ptr::null_mut());
    /// Whether raw mode is on, i.e. whether [`SAVED`] is to be used.
    static RAW: AtomicBool = AtomicBool::new(false);

    /// Signal handler: put the terminal back, then die of the signal as if
    /// it had never been caught. Everything called here is
    /// async-signal-safe (`tcsetattr`, `write`, `signal`, `raise`).
    extern "C" fn restore_and_reraise(signal: libc::c_int) {
        if RAW.load(Ordering::SeqCst) {
            let saved = SAVED.load(Ordering::SeqCst);
            if !saved.is_null() {
                // SAFETY: `saved` points to a leaked, initialised `termios`
                // that is only written while `RAW` is false.
                unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, saved) };
            }
            // Show the cursor again and leave the prompt's line.
            const TIDY: &[u8] = b"\x1b[?25h\r\n";
            // SAFETY: a valid buffer and its length; the result does not matter.
            unsafe { libc::write(libc::STDERR_FILENO, TIDY.as_ptr().cast(), TIDY.len()) };
        }
        // SAFETY: resetting a disposition and raising a signal have no
        // preconditions. The signal is blocked while its handler runs, so
        // it is delivered, with the default action, as soon as we return.
        unsafe {
            libc::signal(signal, libc::SIG_DFL);
            libc::raise(signal);
        }
    }

    /// Raw mode on stdin for as long as this lives. While it does, the
    /// terminal is also restored if the process is killed by a signal.
    struct RawMode {
        original: libc::termios,
        /// What each of [`SIGNALS`] did before, to put back afterwards.
        previous: [libc::sigaction; SIGNALS.len()],
    }

    impl RawMode {
        fn enter() -> Option<RawMode> {
            let mut original = MaybeUninit::<libc::termios>::uninit();
            // SAFETY: `tcgetattr` fills the struct when it returns 0.
            if unsafe { libc::tcgetattr(libc::STDIN_FILENO, original.as_mut_ptr()) } != 0 {
                return None;
            }
            // SAFETY: initialised by the successful call above.
            let original = unsafe { original.assume_init() };
            let mut raw = original;
            // SAFETY: `raw` is a valid `termios`.
            unsafe { libc::cfmakeraw(&mut raw) };
            // Reads return after a tenth of a second with nothing, so that a
            // lone Esc can be recognised and a resize noticed.
            raw.c_cc[libc::VMIN] = 0;
            raw.c_cc[libc::VTIME] = 1;

            // Publish what to restore before anything can go wrong.
            let slot = SAVED.load(Ordering::SeqCst);
            if slot.is_null() {
                SAVED.store(Box::into_raw(Box::new(original)), Ordering::SeqCst);
            } else {
                // SAFETY: `slot` is our own leaked allocation, and the handler
                // only reads it while `RAW` is true, which it is not now.
                unsafe { *slot = original };
            }
            // SAFETY: an all-zero `sigaction` is a valid value to fill in.
            let mut previous: [libc::sigaction; SIGNALS.len()] = unsafe { std::mem::zeroed() };
            // SAFETY: as above.
            let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
            action.sa_sigaction = restore_and_reraise as extern "C" fn(libc::c_int) as libc::sighandler_t;
            for (signal, old) in SIGNALS.iter().zip(previous.iter_mut()) {
                // SAFETY: valid pointers to initialised structs; the handler
                // is async-signal-safe.
                unsafe {
                    libc::sigemptyset(&mut action.sa_mask);
                    libc::sigaction(*signal, &action, old);
                }
            }
            RAW.store(true, Ordering::SeqCst);

            let mode = RawMode { original, previous };
            // SAFETY: `raw` is a valid `termios`. On failure `mode` is
            // dropped, which undoes the above.
            (unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw) } == 0).then_some(mode)
        }
    }

    impl Drop for RawMode {
        fn drop(&mut self) {
            // SAFETY: `original` is the `termios` read in `enter`.
            unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.original) };
            RAW.store(false, Ordering::SeqCst);
            for (signal, old) in SIGNALS.iter().zip(&self.previous) {
                // SAFETY: `old` was filled in by `sigaction` in `enter`.
                unsafe { libc::sigaction(*signal, old, std::ptr::null_mut()) };
            }
        }
    }

    /// Whether stdin has something to read (or is closed), waiting at most
    /// `timeout_ms`. An interrupted wait counts as nothing yet.
    pub(crate) fn stdin_ready(timeout_ms: i32) -> bool {
        let mut fd = libc::pollfd { fd: libc::STDIN_FILENO, events: libc::POLLIN, revents: 0 };
        // SAFETY: one valid `pollfd`.
        unsafe { libc::poll(&mut fd, 1, timeout_ms) > 0 }
    }

    /// The real terminal: keys from stdin in raw mode, drawing on stderr.
    /// Dropping it puts the terminal back as it was, also during a panic;
    /// so does being killed by a signal.
    pub(crate) struct TtyConsole {
        _raw: RawMode,
        painter: Painter,
        style: Styling,
        size: (usize, usize),
    }

    fn query_size() -> (usize, usize) {
        terminal_size::terminal_size_of(std::io::stderr())
            .map_or((80, 24), |(w, h)| (w.0.max(20) as usize, h.0.max(4) as usize))
    }

    impl TtyConsole {
        /// Switch stdin to raw mode. `None` if it is not a terminal.
        pub fn open(style: Styling) -> Option<TtyConsole> {
            let raw = RawMode::enter()?;
            Some(TtyConsole { _raw: raw, painter: Painter::default(), style, size: query_size() })
        }

        /// One byte, or `None` on a timeout.
        fn read_byte() -> std::io::Result<Option<u8>> {
            let mut byte = 0u8;
            // SAFETY: a valid one-byte buffer.
            match unsafe { libc::read(libc::STDIN_FILENO, (&raw mut byte).cast(), 1) } {
                0 => Ok(None),
                n if n > 0 => Ok(Some(byte)),
                _ => {
                    let err = std::io::Error::last_os_error();
                    match err.kind() {
                        std::io::ErrorKind::Interrupted | std::io::ErrorKind::WouldBlock => Ok(None),
                        _ => Err(err),
                    }
                }
            }
        }

        fn write(&self, text: &str) {
            let mut stderr = std::io::stderr().lock();
            let _ = stderr.write_all(text.as_bytes());
            let _ = stderr.flush();
        }
    }

    impl Console for TtyConsole {
        fn size(&self) -> (usize, usize) {
            self.size
        }

        fn read_key(&mut self) -> Key {
            loop {
                let size = query_size();
                if size != self.size {
                    self.size = size;
                    return Key::Resize;
                }
                match Self::read_byte() {
                    Ok(Some(byte)) => return decode_key(byte, &mut || Self::read_byte().ok().flatten()),
                    Ok(None) => {}
                    Err(_) => return Key::Eof,
                }
            }
        }

        fn draw(&mut self, frame: &Frame) {
            let out = self.painter.draw(frame, self.size.0, self.style);
            self.write(&out);
        }

        fn commit(&mut self, lines: &[Rich]) {
            let out = self.painter.commit(lines, self.style);
            self.write(&out);
        }
    }

    impl Drop for TtyConsole {
        fn drop(&mut self) {
            // The terminal settings are restored when `_raw` drops, after this.
            self.write(SHOW_CURSOR);
        }
    }
}

/// A console driven by a list of keys, recording what was drawn.
#[derive(Debug, Default)]
pub(crate) struct ScriptConsole {
    keys: std::collections::VecDeque<Key>,
    pub size: (usize, usize),
    /// Every frame drawn, as plain text lines.
    pub frames: Vec<Vec<String>>,
    /// Every committed line, as plain text.
    pub committed: Vec<String>,
    /// The same, with the styling it would have on stderr.
    pub styled: Vec<String>,
    style: Styling,
}

impl ScriptConsole {
    pub fn new(keys: impl IntoIterator<Item = Key>, size: (usize, usize), style: Styling) -> ScriptConsole {
        ScriptConsole { keys: keys.into_iter().collect(), size, style, ..ScriptConsole::default() }
    }

    /// Keys for typing `text`, with `\n` as Enter.
    #[cfg(test)]
    pub fn typing(text: &str) -> Vec<Key> {
        text.chars().map(|c| if c == '\n' { Key::Enter } else { Key::Char(c) }).collect()
    }

    /// The last frame drawn, joined with newlines.
    #[cfg(test)]
    pub fn last_frame(&self) -> String {
        self.frames.last().map(|lines| lines.join("\n")).unwrap_or_default()
    }
}

impl Console for ScriptConsole {
    fn size(&self) -> (usize, usize) {
        self.size
    }

    /// Running out of script is the end of input.
    fn read_key(&mut self) -> Key {
        self.keys.pop_front().unwrap_or(Key::Eof)
    }

    fn draw(&mut self, frame: &Frame) {
        let width = self.size.0.saturating_sub(1);
        self.frames.push(frame.lines.iter().map(|l| l.clip(width).render(Styling::plain())).collect());
    }

    fn commit(&mut self, lines: &[Rich]) {
        self.committed.extend(lines.iter().map(|l| l.render(Styling::plain())));
        self.styled.extend(lines.iter().map(|l| l.render(self.style)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::Role;

    fn decode(bytes: &[u8]) -> Vec<Key> {
        let mut bytes = bytes.iter().copied();
        let mut keys = Vec::new();
        while let Some(first) = bytes.next() {
            keys.push(decode_key(first, &mut || bytes.next()));
        }
        keys
    }

    #[test]
    fn plain_and_control_keys() {
        assert_eq!(decode(b"a Z"), [Key::Char('a'), Key::Char(' '), Key::Char('Z')]);
        assert_eq!(decode(b"\r\n\t\x7f\x08"), [Key::Enter, Key::Enter, Key::Tab, Key::Backspace, Key::Backspace]);
        assert_eq!(
            decode(b"\x03\x04\x0e\x10\x15\x17"),
            [Key::Ctrl('c'), Key::Ctrl('d'), Key::Ctrl('n'), Key::Ctrl('p'), Key::Ctrl('u'), Key::Ctrl('w')]
        );
        assert_eq!(decode(b"\x00\x1c"), [Key::Unknown, Key::Unknown]);
    }

    #[test]
    fn escape_sequences() {
        assert_eq!(decode(b"\x1b[A\x1b[B\x1b[C\x1b[D"), [Key::Up, Key::Down, Key::Right, Key::Left]);
        assert_eq!(decode(b"\x1bOA\x1bOB\x1bOH\x1bOF"), [Key::Up, Key::Down, Key::Home, Key::End]);
        assert_eq!(
            decode(b"\x1b[H\x1b[F\x1b[1~\x1b[4~\x1b[7~\x1b[8~"),
            [Key::Home, Key::End, Key::Home, Key::End, Key::Home, Key::End]
        );
        assert_eq!(decode(b"\x1b[3~\x1b[5~\x1b[6~"), [Key::Delete, Key::PageUp, Key::PageDown]);
        // Modified arrows still move; unknown sequences are swallowed whole.
        assert_eq!(decode(b"\x1b[1;5A\x1b[1;2B"), [Key::Up, Key::Down]);
        assert_eq!(decode(b"\x1b[200~x\x1b[Zy"), [Key::Unknown, Key::Char('x'), Key::Unknown, Key::Char('y')]);
    }

    #[test]
    fn a_lone_escape_is_escape() {
        assert_eq!(decode(b"\x1b"), [Key::Esc]);
        assert_eq!(decode(b"\x1b\x1b"), [Key::Esc]);
        // Alt-x is ignored rather than read as Esc then x.
        assert_eq!(decode(b"\x1bx"), [Key::Unknown]);
        // A sequence cut short is not a key.
        assert_eq!(decode(b"\x1b["), [Key::Unknown]);
    }

    #[test]
    fn utf8_input() {
        assert_eq!(decode("é日🙂".as_bytes()), [Key::Char('é'), Key::Char('日'), Key::Char('🙂')]);
        assert_eq!(decode(&[0xe6, 0x97]), [Key::Unknown], "truncated sequence");
        assert_eq!(decode(&[0xff, b'a']), [Key::Unknown, Key::Char('a')]);
    }

    #[test]
    fn cancel_keys() {
        for key in [Key::Esc, Key::Ctrl('c'), Key::Ctrl('d'), Key::Eof] {
            assert!(key.cancels());
        }
        assert!(!Key::Enter.cancels() && !Key::Char('q').cancels() && !Key::Ctrl('n').cancels());
    }

    fn frame(lines: &[&str], cursor: Option<(usize, usize)>) -> Frame {
        Frame { lines: lines.iter().map(|l| Rich::plain(*l)).collect(), cursor }
    }

    #[test]
    fn painter_redraws_in_place() {
        let st = Styling::plain();
        let mut painter = Painter::default();
        // First frame: nothing to move over; cursor hidden, left on the last line.
        assert_eq!(
            painter.draw(&frame(&["? env", "> dev", "  prod"], None), 80, st),
            "\r\x1b[J? env\r\n> dev\r\n  prod\x1b[?25l"
        );
        // Second frame: back up two lines first.
        assert_eq!(
            painter.draw(&frame(&["? env", "  dev", "> prod"], None), 80, st),
            "\x1b[2A\r\x1b[J? env\r\n  dev\r\n> prod\x1b[?25l"
        );
        // Committing erases the region and leaves permanent lines.
        assert_eq!(painter.commit(&[Rich::plain("* env: prod")], st), "\x1b[2A\r\x1b[J* env: prod\r\n\x1b[?25h");
        // After a commit the next frame starts where the cursor is.
        assert_eq!(painter.draw(&frame(&["? next"], None), 80, st), "\r\x1b[J? next\x1b[?25l");
    }

    #[test]
    fn painter_places_the_cursor() {
        let st = Styling::plain();
        let mut painter = Painter::default();
        let out = painter.draw(&frame(&["? name", "> bob", "  hint"], Some((1, 5))), 80, st);
        assert_eq!(out, "\r\x1b[J? name\r\n> bob\r\n  hint\x1b[1A\r\x1b[5C\x1b[?25h");
        // The cursor sits on row 1 now, so the next erase goes up one.
        let out = painter.draw(&frame(&["? name", "> bo"], Some((1, 4))), 80, st);
        assert_eq!(out, "\x1b[1A\r\x1b[J? name\r\n> bo\r\x1b[4C\x1b[?25h");
        // Column zero needs no move.
        let out = painter.draw(&frame(&["x"], Some((0, 0))), 80, st);
        assert_eq!(out, "\x1b[1A\r\x1b[Jx\r\x1b[?25h");
    }

    #[test]
    fn painter_never_lets_a_line_wrap() {
        let mut painter = Painter::default();
        let out = painter.draw(&frame(&["0123456789", "日本語日本語"], None), 8, Styling::plain());
        assert_eq!(out, "\r\x1b[J0123456\r\n日本語\x1b[?25l");
        let styled = Frame { lines: vec![Rich::of(Role::Dim, "abcdefghij")], cursor: None };
        assert_eq!(Painter::default().draw(&styled, 6, Styling::colored()), "\r\x1b[J\x1b[2mabcde\x1b[0m\x1b[?25l");
    }

    #[test]
    fn script_console_records_frames_and_ends_with_eof() {
        let mut console = ScriptConsole::new(ScriptConsole::typing("a\n"), (20, 10), Styling::plain());
        console.draw(&frame(&["one", "two"], None));
        console.commit(&[Rich::plain("done")]);
        assert_eq!(console.last_frame(), "one\ntwo");
        assert_eq!(console.committed, ["done"]);
        assert_eq!(
            [console.read_key(), console.read_key(), console.read_key()],
            [Key::Char('a'), Key::Enter, Key::Eof]
        );
    }
}
