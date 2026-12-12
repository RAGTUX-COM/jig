//! The interactive widgets: a filterable select list, a line input and a
//! yes/no question.
//!
//! Each is a plain state machine: [`Widget::handle`] takes a key,
//! [`Widget::frame`] says what to show. Nothing here touches a terminal,
//! so all of it is tested by feeding keys and reading frames.

use crate::style::Role;
use crate::term::{Console, Frame, Key};
use crate::text::{self, Rich};

/// What the widget may assume about the screen.
#[derive(Clone, Copy, Debug)]
pub(crate) struct View {
    pub width: usize,
    pub height: usize,
    pub unicode: bool,
}

impl View {
    pub fn symbols(&self) -> Symbols {
        if self.unicode {
            Symbols {
                question: "?",
                pointer: "❯",
                input: "›",
                done: "✓",
                failed: "✗",
                bullet: "•",
                step: "▸",
                dot: "·",
            }
        } else {
            Symbols {
                question: "?",
                pointer: ">",
                input: ">",
                done: "*",
                failed: "x",
                bullet: "-",
                step: ">",
                dot: "-",
            }
        }
    }
}

/// The glyphs of the prompt UI, with ASCII stand-ins.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Symbols {
    pub question: &'static str,
    pub pointer: &'static str,
    pub input: &'static str,
    pub done: &'static str,
    pub failed: &'static str,
    pub bullet: &'static str,
    pub step: &'static str,
    pub dot: &'static str,
}

pub(crate) enum Step<T> {
    Continue,
    Done(T),
    Cancel,
}

pub(crate) trait Widget {
    type Output;
    fn handle(&mut self, key: Key, view: &View) -> Step<Self::Output>;
    fn frame(&mut self, view: &View) -> Frame;
}

/// Show `widget` on `console` until it is answered or cancelled. The last
/// frame is left as the live region; the caller commits over it.
pub(crate) fn run<W: Widget>(console: &mut dyn Console, widget: &mut W, unicode: bool) -> Option<W::Output> {
    loop {
        let (width, height) = console.size();
        let view = View { width, height, unicode };
        console.draw(&widget.frame(&view));
        match widget.handle(console.read_key(), &view) {
            Step::Continue => {}
            Step::Done(output) => return Some(output),
            Step::Cancel => return None,
        }
    }
}

/// `? title` — the first line of every prompt.
fn question(title: &Rich, view: &View) -> Rich {
    let mut line = Rich::of(Role::Marker, view.symbols().question).with(Role::Plain, " ");
    line.append(title.clone());
    line
}

// ---------------------------------------------------------------------------
// Fuzzy matching
// ---------------------------------------------------------------------------

const MATCH: i32 = 1;
const WORD_START: i32 = 8;
const CONSECUTIVE: i32 = 6;
const MAX_GAP_PENALTY: i32 = 3;

/// Match one term against `haystack` as a subsequence, ignoring case.
/// Returns a score (higher is better) and the matched character positions.
/// Matches at the start of words and in unbroken runs score highest.
fn fuzzy_term(term: &[char], haystack: &[char]) -> Option<(i32, Vec<usize>)> {
    if term.is_empty() {
        return Some((0, Vec::new()));
    }
    let lower: Vec<char> = haystack.iter().flat_map(|c| c.to_lowercase().next()).collect();
    if lower.len() != haystack.len() || term.len() > lower.len() {
        return None;
    }
    let bonus = |j: usize| -> i32 {
        let starts_word = j == 0
            || !haystack[j - 1].is_alphanumeric()
            || (haystack[j - 1].is_lowercase() && haystack[j].is_uppercase());
        MATCH + if starts_word { WORD_START } else { 0 }
    };
    const NONE: i32 = i32::MIN / 2;
    // best[i][j]: the best score with term[i] matched at haystack[j].
    let mut best = vec![vec![NONE; lower.len()]; term.len()];
    let mut from = vec![vec![usize::MAX; lower.len()]; term.len()];
    for j in 0..lower.len() {
        if lower[j] == term[0] {
            best[0][j] = bonus(j) - (j as i32).min(MAX_GAP_PENALTY);
        }
    }
    for i in 1..term.len() {
        for j in i..lower.len() {
            if lower[j] != term[i] {
                continue;
            }
            for p in (i - 1)..j {
                if best[i - 1][p] == NONE {
                    continue;
                }
                let link = if p + 1 == j { CONSECUTIVE } else { -((j - p - 1) as i32).min(MAX_GAP_PENALTY) };
                let score = best[i - 1][p] + link + bonus(j);
                if score > best[i][j] {
                    best[i][j] = score;
                    from[i][j] = p;
                }
            }
        }
    }
    let last = term.len() - 1;
    let (mut j, score) = (0..lower.len())
        .map(|j| (j, best[last][j]))
        .filter(|(_, s)| *s != NONE)
        .max_by_key(|(j, s)| (*s, std::cmp::Reverse(*j)))?;
    let mut positions = vec![j];
    for i in (1..=last).rev() {
        j = from[i][j];
        positions.push(j);
    }
    positions.reverse();
    Some((score, positions))
}

/// Match a filter of space-separated terms; every term has to match.
pub(crate) fn fuzzy(filter: &str, haystack: &str) -> Option<(i32, Vec<usize>)> {
    let haystack: Vec<char> = haystack.chars().collect();
    let mut total = 0;
    let mut positions = Vec::new();
    for term in filter.split_whitespace() {
        let term: Vec<char> = term.chars().flat_map(|c| c.to_lowercase().next()).collect();
        let (score, matched) = fuzzy_term(&term, &haystack)?;
        total += score;
        positions.extend(matched);
    }
    positions.sort_unstable();
    positions.dedup();
    Some((total, positions))
}

// ---------------------------------------------------------------------------
// Select
// ---------------------------------------------------------------------------

/// One row of a [`Select`].
#[derive(Clone, Debug, Default)]
pub(crate) struct Choice {
    /// What is matched against the filter and shown first.
    pub label: String,
    /// Shown after the label in placeholder style (a recipe's positionals).
    pub detail: String,
    /// Shown dimmed in a second column; matched with lower priority.
    pub description: String,
}

impl Choice {
    pub fn new(label: impl Into<String>) -> Choice {
        Choice { label: label.into(), ..Choice::default() }
    }
}

/// A list to pick one (or, with `multi`, several) of, narrowed by typing.
pub(crate) struct Select {
    title: Rich,
    choices: Vec<Choice>,
    multi: bool,
    /// Show the filter line even while it is empty.
    always_filter: bool,
    max_rows: usize,
    filter: String,
    /// Indices into `choices` that pass the filter, best first, with the
    /// label positions to highlight.
    matches: Vec<(usize, Vec<usize>)>,
    /// Index into `matches`.
    cursor: usize,
    /// First visible index into `matches`.
    offset: usize,
    checked: Vec<bool>,
    error: Option<&'static str>,
}

/// Widest label column before descriptions start.
const MAX_LABEL: usize = 32;

impl Select {
    pub fn new(title: Rich, choices: Vec<Choice>) -> Select {
        let checked = vec![false; choices.len()];
        let mut select = Select {
            title,
            choices,
            multi: false,
            always_filter: false,
            max_rows: 8,
            filter: String::new(),
            matches: Vec::new(),
            cursor: 0,
            offset: 0,
            checked,
            error: None,
        };
        select.refilter();
        select
    }

    pub fn multi(mut self) -> Select {
        self.multi = true;
        self
    }

    pub fn with_filter_line(mut self, max_rows: usize) -> Select {
        self.always_filter = true;
        self.max_rows = max_rows;
        self
    }

    fn refilter(&mut self) {
        let mut scored: Vec<(i32, usize, Vec<usize>)> = Vec::new();
        for (index, choice) in self.choices.iter().enumerate() {
            if let Some((score, positions)) = fuzzy(&self.filter, &choice.label) {
                scored.push((score, index, positions));
            } else if let Some((score, _)) = fuzzy(&self.filter, &choice.description) {
                // A match in the description counts, but below any label match.
                scored.push((score - 1000, index, Vec::new()));
            }
        }
        // Best first; declaration order breaks ties.
        scored.sort_by_key(|(score, index, _)| (std::cmp::Reverse(*score), *index));
        self.matches = scored.into_iter().map(|(_, index, positions)| (index, positions)).collect();
        self.cursor = 0;
        self.offset = 0;
    }

    /// Rows available for the list on a screen `height` rows tall.
    fn rows(&self, view: &View) -> usize {
        let chrome = 2 + usize::from(self.shows_filter()) + 1;
        self.max_rows.min(view.height.saturating_sub(chrome)).max(1)
    }

    fn shows_filter(&self) -> bool {
        self.always_filter || !self.filter.is_empty()
    }

    fn step(&mut self, delta: isize) {
        let len = self.matches.len() as isize;
        if len > 0 {
            self.cursor = (self.cursor as isize + delta).rem_euclid(len) as usize;
        }
    }

    fn jump(&mut self, delta: isize) {
        let last = self.matches.len().saturating_sub(1) as isize;
        self.cursor = (self.cursor as isize + delta).clamp(0, last.max(0)) as usize;
    }

    /// The choice under the cursor.
    fn current(&self) -> Option<usize> {
        self.matches.get(self.cursor).map(|(index, _)| *index)
    }
}

impl Widget for Select {
    /// Indices of the chosen rows, in declaration order.
    type Output = Vec<usize>;

    fn handle(&mut self, key: Key, view: &View) -> Step<Vec<usize>> {
        if key.cancels() {
            return Step::Cancel;
        }
        self.error = None;
        let page = self.rows(view) as isize;
        match key {
            Key::Up | Key::Ctrl('p') => self.step(-1),
            Key::Down | Key::Ctrl('n') | Key::Tab => self.step(1),
            Key::PageUp => self.jump(-page),
            Key::PageDown => self.jump(page),
            Key::Home => self.cursor = 0,
            Key::End => self.cursor = self.matches.len().saturating_sub(1),
            Key::Enter if self.multi => {
                let chosen: Vec<usize> = (0..self.choices.len()).filter(|i| self.checked[*i]).collect();
                if chosen.is_empty() {
                    self.error = Some("select at least one with space");
                } else {
                    return Step::Done(chosen);
                }
            }
            Key::Enter => {
                if let Some(index) = self.current() {
                    return Step::Done(vec![index]);
                }
            }
            Key::Char(' ') if self.multi => {
                if let Some(index) = self.current() {
                    self.checked[index] = !self.checked[index];
                }
            }
            Key::Char(c) => {
                self.filter.push(c);
                self.refilter();
            }
            Key::Backspace => {
                self.filter.pop();
                self.refilter();
            }
            Key::Ctrl('u') => {
                self.filter.clear();
                self.refilter();
            }
            Key::Ctrl('w') => {
                let kept = self.filter.trim_end().rfind(' ').map_or(0, |i| i + 1);
                self.filter.truncate(kept);
                self.refilter();
            }
            _ => {}
        }
        Step::Continue
    }

    fn frame(&mut self, view: &View) -> Frame {
        let symbols = view.symbols();
        let rows = self.rows(view);
        // Keep the cursor inside the window.
        self.cursor = self.cursor.min(self.matches.len().saturating_sub(1));
        if self.cursor < self.offset {
            self.offset = self.cursor;
        } else if self.cursor >= self.offset + rows {
            self.offset = self.cursor + 1 - rows;
        }
        self.offset = self.offset.min(self.matches.len().saturating_sub(rows));

        let mut lines = vec![question(&self.title, view)];
        let mut cursor = None;
        if self.shows_filter() {
            let line =
                Rich::of(Role::Marker, symbols.input).with(Role::Plain, " ").with(Role::Plain, self.filter.as_str());
            cursor = Some((lines.len(), line.width()));
            lines.push(line);
        }

        let visible = &self.matches[self.offset..(self.offset + rows).min(self.matches.len())];
        let label_width = |index: usize| {
            let choice = &self.choices[index];
            text::width(&choice.label) + if choice.detail.is_empty() { 0 } else { 1 + text::width(&choice.detail) }
        };
        let column =
            visible.iter().map(|(index, _)| label_width(*index)).filter(|w| *w <= MAX_LABEL).max().unwrap_or(0);
        for (row, (index, positions)) in visible.iter().enumerate() {
            let choice = &self.choices[*index];
            let selected = self.offset + row == self.cursor;
            let mut line = if selected {
                Rich::of(Role::Marker, symbols.pointer).with(Role::Plain, " ")
            } else {
                Rich::plain("  ")
            };
            if self.multi {
                line.push(
                    if self.checked[*index] { Role::Valid } else { Role::Dim },
                    if self.checked[*index] { "[x]" } else { "[ ]" },
                );
                line.push(Role::Plain, " ");
            }
            let base = if selected { Role::Literal } else { Role::Plain };
            for (at, c) in choice.label.chars().enumerate() {
                line.push(if positions.contains(&at) { Role::Match } else { base }, c.to_string());
            }
            if !choice.detail.is_empty() {
                line.push(Role::Plain, " ");
                line.push(Role::Placeholder, choice.detail.as_str());
            }
            if !choice.description.is_empty() {
                line.push(Role::Plain, " ".repeat(column.saturating_sub(label_width(*index)) + 2));
                line.push(Role::Dim, choice.description.as_str());
            }
            lines.push(line);
        }
        if self.matches.is_empty() {
            lines.push(Rich::plain("  ").with(Role::Dim, "no matches"));
        }

        let footer = match self.error {
            Some(error) => Rich::plain("  ").with(Role::Error, format!("{} {error}", symbols.failed)),
            None => {
                let dot = format!(" {} ", symbols.dot);
                let mut parts = Vec::new();
                if self.matches.len() > rows || self.matches.len() != self.choices.len() {
                    parts.push(format!("{} of {}", self.matches.len(), self.choices.len()));
                }
                parts.push(if view.unicode { "↑↓ move" } else { "up/down move" }.to_string());
                if self.multi {
                    parts.push("space toggle".to_string());
                    parts.push("enter confirm".to_string());
                } else {
                    parts.push("enter select".to_string());
                }
                if !self.shows_filter() {
                    parts.push("type to filter".to_string());
                }
                parts.push("esc cancel".to_string());
                Rich::plain("  ").with(Role::Dim, parts.join(&dot))
            }
        };
        lines.push(footer);
        Frame { lines, cursor }
    }
}

// ---------------------------------------------------------------------------
// Input
// ---------------------------------------------------------------------------

/// Checks a line of input; the error is shown under it.
pub(crate) type Validator<'a> = Box<dyn Fn(&str) -> Result<(), String> + 'a>;

/// One line of text, validated before it is accepted.
pub(crate) struct Input<'a> {
    title: Rich,
    /// Lines shown between the title and the input (values entered so far).
    preface: Vec<Rich>,
    text: Vec<char>,
    /// Cursor position, in characters.
    pos: usize,
    secret: bool,
    error: Option<String>,
    validate: Validator<'a>,
}

impl<'a> Input<'a> {
    pub fn new(title: Rich, validate: Validator<'a>) -> Input<'a> {
        Input { title, preface: Vec::new(), text: Vec::new(), pos: 0, secret: false, error: None, validate }
    }

    /// Show a dot per character instead of the text.
    pub fn secret(mut self) -> Input<'a> {
        self.secret = true;
        self
    }

    pub fn preface(mut self, lines: Vec<Rich>) -> Input<'a> {
        self.preface = lines;
        self
    }

    fn word_start(&self) -> usize {
        let mut at = self.pos;
        while at > 0 && self.text[at - 1] == ' ' {
            at -= 1;
        }
        while at > 0 && self.text[at - 1] != ' ' {
            at -= 1;
        }
        at
    }
}

impl Widget for Input<'_> {
    type Output = String;

    fn handle(&mut self, key: Key, _view: &View) -> Step<String> {
        if key.cancels() {
            return Step::Cancel;
        }
        match key {
            Key::Enter => {
                let text: String = self.text.iter().collect();
                return match (self.validate)(&text) {
                    Ok(()) => Step::Done(text),
                    Err(error) => {
                        self.error = Some(error);
                        Step::Continue
                    }
                };
            }
            Key::Resize | Key::Unknown => return Step::Continue,
            _ => {}
        }
        // Any edit clears the complaint about the previous attempt.
        self.error = None;
        match key {
            Key::Char(c) => {
                self.text.insert(self.pos, c);
                self.pos += 1;
            }
            Key::Backspace if self.pos > 0 => {
                self.pos -= 1;
                self.text.remove(self.pos);
            }
            Key::Delete if self.pos < self.text.len() => {
                self.text.remove(self.pos);
            }
            Key::Left | Key::Ctrl('b') => self.pos = self.pos.saturating_sub(1),
            Key::Right | Key::Ctrl('f') => self.pos = (self.pos + 1).min(self.text.len()),
            Key::Home | Key::Ctrl('a') => self.pos = 0,
            Key::End | Key::Ctrl('e') => self.pos = self.text.len(),
            Key::Ctrl('u') => {
                self.text.drain(..self.pos);
                self.pos = 0;
            }
            Key::Ctrl('k') => self.text.truncate(self.pos),
            Key::Ctrl('w') => {
                let start = self.word_start();
                self.text.drain(start..self.pos);
                self.pos = start;
            }
            _ => {}
        }
        Step::Continue
    }

    fn frame(&mut self, view: &View) -> Frame {
        let symbols = view.symbols();
        let mut lines = vec![question(&self.title, view)];
        lines.extend(self.preface.iter().cloned());

        // Show a window of the text that keeps the cursor in sight.
        let shown: Vec<char> =
            if self.secret { vec![if view.unicode { '•' } else { '*' }; self.text.len()] } else { self.text.clone() };
        let avail = view.width.saturating_sub(4).max(4);
        let mut start = 0;
        while shown[start..self.pos].iter().map(|c| text::char_width(*c)).sum::<usize>() > avail {
            start += 1;
        }
        let before: String = shown[start..self.pos].iter().collect();
        let after: String = shown[self.pos..].iter().collect();
        let line = Rich::of(Role::Marker, symbols.input).with(Role::Plain, " ").with(Role::Plain, before);
        let cursor = Some((lines.len(), line.width()));
        lines.push(line.with(Role::Plain, after));

        if let Some(error) = &self.error {
            lines.push(Rich::plain("  ").with(Role::Error, format!("{} {error}", symbols.failed)));
        }
        Frame { lines, cursor }
    }
}

// ---------------------------------------------------------------------------
// Confirm
// ---------------------------------------------------------------------------

/// A yes/no question answered with a single key.
pub(crate) struct Confirm {
    title: Rich,
}

impl Confirm {
    pub fn new(title: Rich) -> Confirm {
        Confirm { title }
    }
}

impl Widget for Confirm {
    type Output = bool;

    fn handle(&mut self, key: Key, _view: &View) -> Step<bool> {
        match key {
            key if key.cancels() => Step::Cancel,
            Key::Char('y' | 'Y' | 't' | 'T') => Step::Done(true),
            Key::Char('n' | 'N' | 'f' | 'F') => Step::Done(false),
            _ => Step::Continue,
        }
    }

    fn frame(&mut self, view: &View) -> Frame {
        let mut line = question(&self.title, view);
        line.push(Role::Plain, " ");
        line.push(Role::Dim, "[y/n]");
        line.push(Role::Plain, " ");
        let cursor = Some((0, line.width()));
        Frame { lines: vec![line], cursor }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Styling;
    use crate::term::ScriptConsole;

    const VIEW: View = View { width: 60, height: 20, unicode: true };

    fn plain(frame: &Frame) -> Vec<String> {
        frame.lines.iter().map(|l| l.render(Styling::plain())).collect()
    }

    fn feed<W: Widget>(widget: &mut W, keys: &[Key], view: &View) -> Option<Step<W::Output>> {
        let mut last = None;
        for key in keys {
            widget.frame(view);
            match widget.handle(*key, view) {
                Step::Continue => {}
                other => {
                    last = Some(other);
                    break;
                }
            }
        }
        last
    }

    fn done<T>(step: Option<Step<T>>) -> T {
        match step {
            Some(Step::Done(value)) => value,
            Some(Step::Cancel) => panic!("cancelled"),
            _ => panic!("not finished"),
        }
    }

    // --- fuzzy ---

    #[test]
    fn fuzzy_matches_subsequences_ignoring_case() {
        assert!(fuzzy("dpl", "deploy").is_some());
        assert!(fuzzy("DEP", "deploy").is_some());
        assert!(fuzzy("dbm", "db migrate").is_some());
        assert!(fuzzy("xyz", "deploy").is_none());
        assert!(fuzzy("deployy", "deploy").is_none());
        assert_eq!(fuzzy("", "deploy"), Some((0, vec![])));
    }

    #[test]
    fn fuzzy_reports_the_matched_positions() {
        assert_eq!(fuzzy("dep", "deploy").unwrap().1, [0, 1, 2]);
        // Word starts win over the first occurrence: `m` is the m of migrate.
        assert_eq!(fuzzy("dm", "db migrate").unwrap().1, [0, 3]);
        assert_eq!(fuzzy("db mig", "db migrate").unwrap().1, [0, 1, 3, 4, 5]);
        assert_eq!(fuzzy("mig db", "db migrate").unwrap().1, [0, 1, 3, 4, 5], "terms match in any order");
    }

    #[test]
    fn fuzzy_prefers_prefixes_word_starts_and_runs() {
        let score = |filter: &str, text: &str| fuzzy(filter, text).unwrap().0;
        assert!(score("bu", "build") > score("bu", "db rebuild"));
        assert!(score("mig", "db migrate") > score("mig", "admin logs"));
        assert!(score("t", "test") > score("t", "fmt"));
        assert!(score("dep", "deploy") > score("dep", "db seed --pre"));
    }

    // --- select ---

    fn envs() -> Select {
        Select::new(Rich::plain("env"), ["dev", "staging", "prod"].map(Choice::new).to_vec())
    }

    #[test]
    fn select_lists_choices_with_a_pointer() {
        let mut select = envs();
        assert_eq!(
            plain(&select.frame(&VIEW)),
            ["? env", "❯ dev", "  staging", "  prod", "  ↑↓ move · enter select · type to filter · esc cancel"]
        );
        assert_eq!(select.frame(&VIEW).cursor, None, "no text cursor until something is typed");
    }

    #[test]
    fn select_moves_wraps_and_picks() {
        assert_eq!(done(feed(&mut envs(), &[Key::Enter], &VIEW)), [0]);
        assert_eq!(done(feed(&mut envs(), &[Key::Down, Key::Enter], &VIEW)), [1]);
        assert_eq!(done(feed(&mut envs(), &[Key::Ctrl('n'), Key::Ctrl('n'), Key::Ctrl('p'), Key::Enter], &VIEW)), [1]);
        assert_eq!(done(feed(&mut envs(), &[Key::Up, Key::Enter], &VIEW)), [2], "up from the top wraps");
        assert_eq!(done(feed(&mut envs(), &[Key::Down, Key::Down, Key::Down, Key::Enter], &VIEW)), [0]);
        assert_eq!(done(feed(&mut envs(), &[Key::End, Key::Enter], &VIEW)), [2]);
        assert_eq!(done(feed(&mut envs(), &[Key::End, Key::Home, Key::Tab, Key::Enter], &VIEW)), [1]);
    }

    #[test]
    fn select_filters_as_you_type() {
        let mut select = envs();
        feed(&mut select, &[Key::Char('p')], &VIEW);
        let frame = select.frame(&VIEW);
        assert_eq!(plain(&frame), ["? env", "› p", "❯ prod", "  1 of 3 · ↑↓ move · enter select · esc cancel"]);
        assert_eq!(frame.cursor, Some((1, 3)));
        assert_eq!(done(feed(&mut select, &[Key::Enter], &VIEW)), [2]);

        // Nothing matches: enter does nothing, backspace recovers.
        let mut select = envs();
        feed(&mut select, &[Key::Char('z'), Key::Enter], &VIEW);
        assert_eq!(
            plain(&select.frame(&VIEW)),
            ["? env", "› z", "  no matches", "  0 of 3 · ↑↓ move · enter select · esc cancel"]
        );
        assert_eq!(done(feed(&mut select, &[Key::Backspace, Key::Enter], &VIEW)), [0]);
        // Ctrl-U clears the whole filter, Ctrl-W the last word.
        let mut select = envs();
        feed(&mut select, &ScriptConsole::typing("st ag"), &VIEW);
        feed(&mut select, &[Key::Ctrl('w')], &VIEW);
        assert_eq!(select.filter, "st ");
        feed(&mut select, &[Key::Ctrl('u')], &VIEW);
        assert_eq!(select.filter, "");
    }

    #[test]
    fn select_cancels() {
        for key in [Key::Esc, Key::Ctrl('c'), Key::Ctrl('d'), Key::Eof] {
            assert!(matches!(feed(&mut envs(), &[Key::Down, key], &VIEW), Some(Step::Cancel)));
        }
    }

    #[test]
    fn multi_select_toggles_and_needs_one() {
        let mut select = envs().multi();
        feed(&mut select, &[Key::Enter], &VIEW);
        assert_eq!(
            plain(&select.frame(&VIEW)),
            ["? env", "❯ [ ] dev", "  [ ] staging", "  [ ] prod", "  ✗ select at least one with space"]
        );
        let step = feed(&mut select, &[Key::Char(' '), Key::Down, Key::Down, Key::Char(' ')], &VIEW);
        assert!(step.is_none());
        assert_eq!(
            plain(&select.frame(&VIEW)),
            [
                "? env",
                "  [x] dev",
                "  [ ] staging",
                "❯ [x] prod",
                "  ↑↓ move · space toggle · enter confirm · type to filter · esc cancel"
            ]
        );
        // Toggle the middle one too and confirm: indices come back in declaration order.
        assert_eq!(done(feed(&mut select, &[Key::Up, Key::Char(' '), Key::Enter], &VIEW)), [0, 1, 2]);
        let mut select = envs().multi();
        assert_eq!(
            done(feed(
                &mut select,
                &[Key::End, Key::Char(' '), Key::Home, Key::Char(' '), Key::Char(' '), Key::Enter],
                &VIEW
            )),
            [2]
        );
    }

    fn numbered(n: usize) -> Select {
        let choices = (1..=n)
            .map(|i| Choice {
                label: format!("recipe{i}"),
                detail: String::new(),
                description: format!("Does thing {i}"),
            })
            .collect();
        Select::new(Rich::plain("Choose a recipe"), choices).with_filter_line(15)
    }

    #[test]
    fn select_scrolls_within_the_terminal_height() {
        let view = View { width: 60, height: 8, unicode: true };
        let mut select = numbered(30);
        let frame = select.frame(&view);
        // Title, filter, four rows, footer: one line spare of the eight.
        assert_eq!(
            plain(&frame),
            [
                "? Choose a recipe",
                "› ",
                "❯ recipe1  Does thing 1",
                "  recipe2  Does thing 2",
                "  recipe3  Does thing 3",
                "  recipe4  Does thing 4",
                "  30 of 30 · ↑↓ move · enter select · esc cancel"
            ]
        );
        assert_eq!(frame.cursor, Some((1, 2)));
        feed(&mut select, &[Key::Down; 5], &view);
        assert_eq!(
            plain(&select.frame(&view))[2..6],
            [
                "  recipe3  Does thing 3",
                "  recipe4  Does thing 4",
                "  recipe5  Does thing 5",
                "❯ recipe6  Does thing 6"
            ]
        );
        feed(&mut select, &[Key::PageDown], &view);
        assert_eq!(plain(&select.frame(&view))[5], "❯ recipe10  Does thing 10");
        feed(&mut select, &[Key::End], &view);
        assert_eq!(
            plain(&select.frame(&view))[2..6],
            [
                "  recipe27  Does thing 27",
                "  recipe28  Does thing 28",
                "  recipe29  Does thing 29",
                "❯ recipe30  Does thing 30"
            ]
        );
        feed(&mut select, &[Key::Down], &view);
        assert_eq!(plain(&select.frame(&view))[2], "❯ recipe1  Does thing 1", "wraps to the top");
        // A taller terminal shows more, up to the widget's own limit.
        assert_eq!(numbered(30).frame(&View { height: 40, ..view }).lines.len(), 3 + 15);
        // A tiny one still shows one row.
        assert_eq!(numbered(30).frame(&View { height: 2, ..view }).lines.len(), 3 + 1);
    }

    #[test]
    fn select_survives_a_resize_that_hides_the_cursor_row() {
        let tall = View { width: 60, height: 30, unicode: true };
        let short = View { width: 60, height: 7, unicode: true };
        let mut select = numbered(30);
        feed(&mut select, &[Key::Down; 12], &tall);
        feed(&mut select, &[Key::Resize], &short);
        let lines = plain(&select.frame(&short));
        assert_eq!(lines.len(), 6);
        assert!(lines.iter().any(|l| l.starts_with("❯ recipe13")), "{lines:?}");
    }

    #[test]
    fn select_ranks_matches_and_falls_back_to_descriptions() {
        let choices = vec![
            Choice { label: "db rebuild".into(), detail: String::new(), description: "Recreate the database".into() },
            Choice { label: "build".into(), detail: "[TARGET]".into(), description: "Compile the project".into() },
            Choice { label: "deploy".into(), detail: "<ENV>".into(), description: "Ship a release build".into() },
            Choice { label: "fmt".into(), detail: String::new(), description: String::new() },
        ];
        let mut select = Select::new(Rich::plain("Choose a recipe"), choices).with_filter_line(15);
        feed(&mut select, &ScriptConsole::typing("build"), &VIEW);
        assert_eq!(
            plain(&select.frame(&VIEW)),
            [
                "? Choose a recipe",
                "› build",
                "❯ build [TARGET]  Compile the project",
                "  db rebuild      Recreate the database",
                "  deploy <ENV>    Ship a release build",
                "  3 of 4 · ↑↓ move · enter select · esc cancel"
            ]
        );
        assert_eq!(done(feed(&mut select, &[Key::Enter], &VIEW)), [1]);
    }

    #[test]
    fn select_highlights_matched_characters() {
        let mut select = envs();
        feed(&mut select, &ScriptConsole::typing("sg"), &VIEW);
        let line = select.frame(&VIEW).lines[2].render(Styling::colored());
        assert_eq!(
            line,
            "\x1b[1;36m❯\x1b[0m \x1b[1;4ms\x1b[0m\x1b[1;36mta\x1b[0m\x1b[1;4mg\x1b[0m\x1b[1;36ming\x1b[0m"
        );
    }

    #[test]
    fn ascii_symbols_when_unicode_is_off() {
        let view = View { unicode: false, ..VIEW };
        let mut select = envs();
        assert_eq!(
            plain(&select.frame(&view)),
            ["? env", "> dev", "  staging", "  prod", "  up/down move - enter select - type to filter - esc cancel"]
        );
        assert!(plain(&select.frame(&view)).iter().all(|l| l.is_ascii()));
    }

    // --- input ---

    fn number<'a>() -> Input<'a> {
        Input::new(
            Rich::plain("replicas"),
            Box::new(|text| text.parse::<u8>().map(|_| ()).map_err(|_| format!("expected a number, got `{text}`"))),
        )
    }

    #[test]
    fn input_edits_a_line() {
        let mut input = number();
        feed(&mut input, &ScriptConsole::typing("124"), &VIEW);
        feed(&mut input, &[Key::Left, Key::Backspace, Key::Char('3')], &VIEW);
        let frame = input.frame(&VIEW);
        assert_eq!(plain(&frame), ["? replicas", "› 134"]);
        assert_eq!(frame.cursor, Some((1, 4)), "after the 3, before the 4");
        feed(&mut input, &[Key::Home, Key::Delete, Key::End, Key::Char('0')], &VIEW);
        assert_eq!(plain(&input.frame(&VIEW)), ["? replicas", "› 340"]);
        feed(&mut input, &[Key::Ctrl('a'), Key::Right, Key::Ctrl('k')], &VIEW);
        assert_eq!(plain(&input.frame(&VIEW)), ["? replicas", "› 3"]);
        feed(&mut input, &[Key::Char('7'), Key::Ctrl('u')], &VIEW);
        assert_eq!(plain(&input.frame(&VIEW)), ["? replicas", "› "]);
        // Keys at the edges do nothing.
        feed(&mut input, &[Key::Backspace, Key::Left, Key::Delete, Key::Right, Key::Ctrl('w')], &VIEW);
        assert_eq!(input.frame(&VIEW).cursor, Some((1, 2)));
    }

    #[test]
    fn input_validates_and_asks_again_inline() {
        let mut input = number();
        let step = feed(&mut input, &ScriptConsole::typing("many\n"), &VIEW);
        assert!(step.is_none(), "an invalid answer is not accepted");
        assert_eq!(plain(&input.frame(&VIEW)), ["? replicas", "› many", "  ✗ expected a number, got `many`"]);
        // The text is still there to fix; editing clears the error.
        feed(&mut input, &[Key::Ctrl('u')], &VIEW);
        assert_eq!(plain(&input.frame(&VIEW)), ["? replicas", "› "]);
        assert_eq!(done(feed(&mut input, &ScriptConsole::typing("4\n"), &VIEW)), "4");
    }

    #[test]
    fn input_deletes_words() {
        let mut input = Input::new(Rich::plain("message"), Box::new(|_| Ok(())));
        feed(&mut input, &ScriptConsole::typing("fix the  build"), &VIEW);
        feed(&mut input, &[Key::Ctrl('w')], &VIEW);
        assert_eq!(plain(&input.frame(&VIEW))[1], "› fix the  ");
        feed(&mut input, &[Key::Ctrl('w')], &VIEW);
        assert_eq!(plain(&input.frame(&VIEW))[1], "› fix ");
    }

    #[test]
    fn secret_input_is_never_shown() {
        let mut input = Input::new(Rich::plain("token"), Box::new(|_| Ok(()))).secret();
        feed(&mut input, &ScriptConsole::typing("hunter2"), &VIEW);
        let frame = input.frame(&VIEW);
        assert_eq!(plain(&frame), ["? token", "› •••••••"]);
        assert_eq!(frame.cursor, Some((1, 9)));
        assert_eq!(done(feed(&mut input, &[Key::Enter], &VIEW)), "hunter2");
    }

    #[test]
    fn input_scrolls_long_text_and_counts_wide_characters() {
        let narrow = View { width: 14, height: 10, unicode: true };
        let mut input = Input::new(Rich::plain("name"), Box::new(|_| Ok(())));
        feed(&mut input, &ScriptConsole::typing("abcdefghijklmnop"), &narrow);
        let frame = input.frame(&narrow);
        assert_eq!(plain(&frame)[1], "› ghijklmnop");
        assert_eq!(frame.cursor, Some((1, 12)));
        let mut input = Input::new(Rich::plain("name"), Box::new(|_| Ok(())));
        feed(&mut input, &ScriptConsole::typing("日本"), &VIEW);
        assert_eq!(input.frame(&VIEW).cursor, Some((1, 6)));
    }

    #[test]
    fn input_shows_values_entered_so_far() {
        let mut input = Input::new(Rich::plain("files"), Box::new(|_| Ok(())))
            .preface(vec![Rich::plain("  • a.sql"), Rich::plain("  • b.sql")]);
        feed(&mut input, &ScriptConsole::typing("c"), &VIEW);
        let frame = input.frame(&VIEW);
        assert_eq!(plain(&frame), ["? files", "  • a.sql", "  • b.sql", "› c"]);
        assert_eq!(frame.cursor, Some((3, 3)));
    }

    #[test]
    fn input_cancels() {
        for key in [Key::Esc, Key::Ctrl('c'), Key::Ctrl('d'), Key::Eof] {
            assert!(matches!(feed(&mut number(), &[Key::Char('1'), key], &VIEW), Some(Step::Cancel)));
        }
    }

    // --- confirm ---

    #[test]
    fn confirm_takes_one_key() {
        let mut confirm = Confirm::new(Rich::plain("strict"));
        let frame = confirm.frame(&VIEW);
        assert_eq!(plain(&frame), ["? strict [y/n] "]);
        assert_eq!(frame.cursor, Some((0, 15)));
        assert!(done(feed(&mut Confirm::new(Rich::new()), &[Key::Char('y')], &VIEW)));
        assert!(!done(feed(&mut Confirm::new(Rich::new()), &[Key::Char('N')], &VIEW)));
        // Enter alone is not an answer; other keys are ignored.
        assert!(feed(&mut Confirm::new(Rich::new()), &[Key::Enter, Key::Char('x')], &VIEW).is_none());
        assert!(matches!(feed(&mut Confirm::new(Rich::new()), &[Key::Esc], &VIEW), Some(Step::Cancel)));
    }

    // --- the driver ---

    #[test]
    fn run_draws_a_frame_per_key_and_stops() {
        let mut console = ScriptConsole::new([Key::Down, Key::Enter], (60, 20), Styling::plain());
        assert_eq!(run(&mut console, &mut envs(), true), Some(vec![1]));
        assert_eq!(console.frames.len(), 2);
        assert_eq!(console.frames[1][2], "❯ staging");
        // Running out of input cancels rather than spinning.
        let mut console = ScriptConsole::new([Key::Down], (60, 20), Styling::plain());
        assert_eq!(run(&mut console, &mut envs(), true), None);
    }
}
