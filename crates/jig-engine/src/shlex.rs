//! A small lexer for POSIX shell text, used to decide how a reference to
//! an interpolated value must be written where the interpolation stands.
//!
//! The script is given as static text with *holes*. A value never becomes
//! part of the script: the renderer passes it in an environment variable and
//! writes a reference to that variable into the hole, in the form that the
//! hole's context calls for (`"${name}"` as a word, `${name}` inside double
//! quotes, and so on). A reference in the wrong form expands to the wrong
//! text, or not at all, but it does not run anything, with one exception:
//! the places where a shell *evaluates* what a variable holds. Those are
//! arithmetic (`$((...))`, `((...))`, the arguments of `let`, the count of
//! zsh's `repeat`), array subscripts and the keys of an array assignment,
//! the operands of the numeric tests of `[[ ... ]]`, an offset or a length
//! in `${...}`, what is assigned to a variable that is kept as a number,
//! the name of a variable given to `export` and its kin, glob
//! qualifiers, and the target of `>&` or `<&` (which bash before 5.3
//! expands a second time). The lexer must recognise those and refuse them
//! ([`Unsafe`]), along with the places where a reference would not expand.
//! Wherever shells may disagree about such a place, or the lexer does not
//! model a construct, the answer is a refusal, never a guess; from the
//! first construct it cannot follow, every later hole is refused as well.
//!
//! What the lexer cannot know is what a *command* does with its
//! arguments. `eval`, `sh -c` and `trap` run them; `read`, `printf -v` and
//! `test -v` take the name of a variable, and evaluate a subscript in it;
//! in zsh every builtin that takes a number evaluates it as an expression.
//! `let`, `unset`, and `export`, `declare`, `typeset`, `local` and
//! `readonly` are recognised when they are written plainly as the first
//! word of a command, and that is all.
//!
//! The lexer is linear in the length of the script and does not panic.

/// How a hole sits in its word (see [`Context::Word`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct WordFlags {
    /// The hole touches other text (or sits between two operators), so that
    /// rendering nothing would join what is on either side of it into
    /// something else: `<<`, `&&`, a comment, a file-descriptor number...
    /// The renderer writes `''` instead of nothing.
    pub glued: bool,
    /// The hole is in the value of an assignment word (`name=...`) or in
    /// the word of `${name:-...}`. A list is then written as one word,
    /// because a second word after an assignment would be run as a command.
    pub assignment: bool,
}

/// Where a hole is, as far as writing a reference there is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Context {
    /// Unquoted, in a command: the value becomes one shell word.
    Word(WordFlags),
    /// Inside `"..."` or `$"..."`, or in a here-document whose delimiter
    /// is not quoted: where `${name}` expands and nothing splits the result.
    DoubleQuoted,
    /// Inside `'...'`.
    SingleQuoted,
    /// Inside a `#` comment.
    Comment,
}

/// Why a hole cannot take a reference to a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unsafe {
    /// In a here-document whose delimiter is quoted: nothing expands there.
    QuotedHeredoc,
    /// Inside `` `...` ``, which the lexer does not follow.
    Backquotes,
    /// Inside `${...}`, other than in the word of `${name:-word}` and its
    /// kin: an offset or a length is evaluated as arithmetic.
    ParameterExpansion,
    /// In the word of `${name:=word}` outside double quotes: the result
    /// of that expansion is the variable as assigned, which the shell
    /// splits into words whatever was quoted in the word.
    UnquotedAssignment,
    /// Inside `$((...))` or `((...))`: what a variable holds is evaluated.
    Arithmetic,
    /// Inside `$'...'`: nothing expands there.
    AnsiQuotes,
    /// Directly after an unescaped backslash, which would escape the
    /// reference.
    AfterBackslash,
    /// Directly after an unescaped `$`.
    AfterDollar,
    /// Directly after a special parameter: `$$`, `$#`, `$?`... (zsh reads
    /// `$#` followed by `$` as the length of `$$`.)
    AfterParameter,
    /// Inside the `[...]` of `name[...]=` or `$name[...]`: an array
    /// subscript, which shells evaluate as arithmetic.
    Subscript,
    /// An operand of `-eq`, `-lt`, `-t`... inside `[[ ... ]]`, which shells
    /// evaluate as arithmetic.
    ArithmeticTest,
    /// What `-v` tests inside `[[ ... ]]`: the name of a variable, in
    /// which shells evaluate a subscript.
    NameTest,
    /// The count of zsh's `repeat` loop, which is an arithmetic expression.
    RepeatCount,
    /// What is assigned to a variable that shells keep as a number
    /// (`RANDOM`, `OPTIND`, `COLUMNS`..., or one declared with `-i`): the
    /// assignment evaluates it as arithmetic.
    IntegerVariable,
    /// The name of a variable, given to `export`, `declare`, `unset` or
    /// the like (or assigned to a reference made with `declare -n`): shells
    /// evaluate a subscript in it.
    VariableName,
    /// The target of `>&` or `<&`, which is the number of a file
    /// descriptor to duplicate (or `-`). Given anything else after `>&`,
    /// bash before 5.3 takes the word for the name of a file to send
    /// both outputs to and expands it a second time: a command
    /// substitution that the value holds is run.
    DescriptorTarget,
    /// Inside parentheses that are part of a word, as in `*(...)` or
    /// `!(...)`: a glob pattern, which shells read by rules of their own
    /// (zsh runs the text of `(e:...:)` as a command).
    PatternParentheses,
    /// After something the lexer could not follow; the text says what.
    Unclear(&'static str),
}

impl Unsafe {
    /// The shell evaluates what stands here as a number, or expands it
    /// again unless it is one: an integer, and nothing else, is safe to
    /// pass.
    fn is_numeric(self) -> bool {
        matches!(
            self,
            Unsafe::Arithmetic
                | Unsafe::Subscript
                | Unsafe::ArithmeticTest
                | Unsafe::RepeatCount
                | Unsafe::IntegerVariable
                | Unsafe::DescriptorTarget
        )
    }
}

/// How a reference to an integer is written in a place where the shell
/// evaluates it. (A value that is not an integer is never written there.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Number {
    /// The variable's name alone, as in `$(( 5 - name ))`: an operand of
    /// an arithmetic expression. Unlike `${name}`, whose digits become
    /// part of the expression's text, it cannot run into what stands
    /// next to it (`5-${name}` is `5--3` for -3, which zsh rejects).
    Name,
    /// `${name}`, as a subscript: `array[${name}]`.
    Reference,
    /// `"${name}"`: a word of a command.
    Word,
}

/// What the lexer has found out about a hole.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Hole {
    /// How a reference to any value is written there, or why none can be.
    pub place: Result<Context, Unsafe>,
    /// Where the place is refused because the shell evaluates it as a
    /// number, and the hole stands there as a number of its own: how a
    /// reference to an integer is written.
    pub number: Option<Number>,
}

/// One piece of a script: static text, or a place where a value goes.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Piece<'a> {
    Text(&'a str),
    Hole,
}

/// The context of every hole in `pieces`, in order.
#[cfg(test)]
pub(crate) fn classify(pieces: &[Piece<'_>]) -> Vec<Result<Context, Unsafe>> {
    examine(pieces).into_iter().map(|hole| hole.place).collect()
}

/// What can be written in every hole of `pieces`, in order.
pub(crate) fn examine(pieces: &[Piece<'_>]) -> Vec<Hole> {
    let mut items = Vec::new();
    let mut holes = 0;
    for piece in pieces {
        match piece {
            Piece::Text(text) => items.extend(text.chars().map(Item::Char)),
            Piece::Hole => {
                items.push(Item::Hole(holes));
                holes += 1;
            }
        }
    }
    let mut lexer = Lexer {
        items,
        pos: 0,
        out: vec![None; holes],
        numbers: vec![None; holes],
        stack: vec![Frame::new(Kind::Shell(Shell::new(true, false, true)), None, 0)],
        outermost: Frame::new(Kind::Shell(Shell::new(true, false, true)), None, 0),
        spare: Shell::new(true, false, true),
        pending_heredocs: 0,
        limits: Vec::new(),
        after_variable: None,
        continued_at: None,
        poison: None,
    };
    lexer.run();
    let fallback = Unsafe::Unclear(lexer.poison.unwrap_or("the end of the script"));
    lexer
        .out
        .into_iter()
        .zip(lexer.numbers)
        .map(|(result, number)| match result {
            Some(Err(reason)) if reason.is_numeric() => Hole { place: Err(reason), number },
            Some(place) => Hole { place, number: None },
            None => Hole { place: Err(fallback), number: None },
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Item {
    Char(char),
    Hole(usize),
}

/// Where a `case` statement is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Case {
    /// After `case`: the word being matched comes next.
    Subject,
    /// After that word: `in` comes next.
    ExpectIn,
    /// Before a pattern list (or `esac`).
    PatternStart,
    /// In a pattern list; `paren` says it began with `(`.
    InPattern { paren: bool },
    /// In the commands of a clause.
    Body,
}

struct Heredoc {
    delimiter: String,
    /// Any part of the delimiter was quoted: the body is not expanded.
    quoted: bool,
    /// `<<-`: leading tabs are stripped.
    strip_tabs: bool,
}

/// The body of a here-document that is being read. Until it ends, the
/// script ends there as far as everything inside it is concerned.
struct Limit {
    /// Where the body ends: at the start of the delimiter line.
    end: usize,
    /// Where the script goes on: after the delimiter line.
    after: usize,
    /// How many frames are on the stack while the body itself is read.
    depth: usize,
    /// The here-documents of the same line that follow this one, last first.
    rest: Vec<Heredoc>,
}

/// How deep here-documents may nest (through `$(...)` in their bodies)
/// before the lexer gives up; each level reads its lines once more. (As it
/// is, a document inside `$(...)` that has a parenthesis in it is given up
/// on first; this bound keeps the lexer linear whatever becomes of that.)
const MAX_HEREDOC_NESTING: usize = 8;

/// The word being read in a shell frame.
#[derive(Default)]
struct Word {
    /// Nothing has been read for it yet.
    started: bool,
    /// It consists of ordinary characters only, collected in `text`.
    plain: bool,
    text: String,
    /// It began with `name=`.
    assignment: bool,
    /// It contained an empty `()`: a function definition.
    function: bool,
}

/// A name as shells define it.
fn is_name(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|c| c == '_' || c.is_ascii_alphabetic())
        && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

impl Word {
    fn opaque(&mut self) {
        self.started = true;
        self.plain = false;
    }

    fn push(&mut self, c: char) {
        if !self.started {
            self.started = true;
            self.plain = true;
        }
        if self.plain {
            if c == '=' && !self.assignment && is_assignment_target(&self.text) {
                self.assignment = true;
            }
            self.text.push(c);
        }
    }
}

/// `name`, `name+`, `name[...]` or `name[...]+`: what may precede the `=`
/// of an assignment.
fn is_assignment_target(text: &str) -> bool {
    let text = text.strip_suffix('+').unwrap_or(text);
    let name = match text.find('[') {
        Some(at) if text.ends_with(']') => &text[..at],
        Some(_) => return false,
        None => text,
    };
    is_name(name)
}

/// A context in which commands are read: the script itself, `( ... )`,
/// `$( ... )`, `<( ... )`.
struct Shell {
    /// The script itself: nothing closes it.
    base: bool,
    /// `$(...)` or `<(...)`: old shells find its end by counting
    /// parentheses, so anything unbalanced inside is not trusted.
    substitution: bool,
    /// Only blanks have been read in it so far.
    blank: bool,
    /// The next word is in command position: a reserved word counts.
    command: bool,
    /// The next word is the name after `function`.
    function_name: bool,
    /// The next word is the count after zsh's `repeat`.
    repeat: bool,
    /// So far the command being read consists of assignments and
    /// redirections only: the word that names the command is still to
    /// come, and another assignment is an assignment (`A=1 B=2 command`),
    /// not an argument that looks like one (`env B=2 command`).
    prefix: bool,
    /// The next word is the target of a redirection.
    target: bool,
    /// ...of one that duplicates a file descriptor: `>&` or `<&`.
    duplicate: bool,
    /// The command being read is `let`: its arguments are arithmetic.
    evaluates: bool,
    /// The command being read is `unset`: its arguments are names.
    names: bool,
    /// The command being read is `declare`, `typeset`, `local`, `export`
    /// or `readonly`...
    declaring: bool,
    /// ...with an option that makes its variables numbers (`-i`, or zsh's
    /// `-E` and `-F`), or it is zsh's `integer` or `float`.
    integers: bool,
    /// ...with the option that makes its variables references to other
    /// variables (`-n`): what is assigned is a name.
    references: bool,
    /// Between `[[` and `]]`, where an unquoted `-n` or `<` is an operator.
    double_bracket: bool,
    /// The parentheses of this frame are part of a word, as in `f()`,
    /// `a=(...)` or `*(.)`.
    glued: bool,
    /// They are the parentheses of an array assignment, `name=(...)`.
    array: bool,
    /// The previous word, if it was plain text.
    last_word: String,
    /// The holes that were given a context in the word being read (in its
    /// quoted parts too), and in the word before it.
    word_holes: Vec<usize>,
    last_word_holes: Vec<usize>,
    word: Word,
    cases: Vec<Case>,
    heredocs: Vec<Heredoc>,
}

impl Shell {
    /// Move the innermost `case` statement on.
    fn set_case(&mut self, state: Case) {
        if let Some(case) = self.cases.last_mut() {
            *case = state;
        }
    }

    fn new(base: bool, substitution: bool, command: bool) -> Shell {
        Shell {
            base,
            substitution,
            blank: true,
            command,
            function_name: false,
            repeat: false,
            prefix: false,
            target: false,
            duplicate: false,
            evaluates: false,
            names: false,
            declaring: false,
            integers: false,
            references: false,
            double_bracket: false,
            glued: false,
            array: false,
            last_word: String::new(),
            word_holes: Vec::new(),
            last_word_holes: Vec::new(),
            word: Word::default(),
            cases: Vec::new(),
            heredocs: Vec::new(),
        }
    }
}

enum Kind {
    Shell(Shell),
    /// `"..."` or `$"..."`; with `heredoc`, the body of a here-document
    /// whose delimiter is not quoted, which is read the same way except
    /// that `"` means nothing in it.
    Double {
        heredoc: bool,
    },
    Single,
    /// `$'...'`
    Ansi,
    /// `${...}`. With `word`, what is being read is the word of
    /// `${name:-word}`, `${name:=word}`, `${name:+word}` or `${name:?word}`
    /// (with or without the colon), which is expanded like any other text.
    Param {
        word: bool,
    },
    /// `$((...))` or `((...))`, with the number of open parentheses.
    Arith {
        depth: usize,
    },
}

struct Frame {
    kind: Kind,
    /// Why a hole here cannot be filled, whatever the quoting: the frame
    /// is, or is quoted text inside, an expansion that reads its text again.
    guard: Option<Unsafe>,
    /// The frame is, or is inside, double quotes (up to the nearest shell frame).
    in_double: bool,
    /// The frame is, or is inside, `$(...)`.
    in_substitution: bool,
    /// The frame is part of the target of `>&` or `<&`: quoted text in
    /// that word, or an expansion, the commands of `$(...)` included,
    /// since what they print is the target.
    descriptor: bool,
    /// How many `[` of an array subscript are open in this frame.
    subscript: usize,
    /// Where in the stack the shell frame is whose word this frame is part
    /// of (the frame itself, for a shell frame).
    owner: usize,
}

impl Frame {
    /// A frame to go on a stack that holds `depth` frames, the last of
    /// which is `parent`.
    fn new(kind: Kind, parent: Option<&Frame>, depth: usize) -> Frame {
        let owner = match (&kind, parent) {
            (Kind::Shell(_), _) | (_, None) => depth,
            (_, Some(parent)) => parent.owner,
        };
        Frame { owner, ..Frame::with_parent(kind, parent) }
    }

    fn with_parent(kind: Kind, parent: Option<&Frame>) -> Frame {
        let (guard, in_double, in_substitution, descriptor) = parent.map_or((None, false, false, false), |p| {
            // Text inside a subscript is evaluated with the subscript.
            let guard = p.guard.or((p.subscript > 0).then_some(Unsafe::Subscript));
            let descriptor = p.descriptor || matches!(&p.kind, Kind::Shell(shell) if shell.target && shell.duplicate);
            (guard, p.in_double, p.in_substitution, descriptor)
        });
        let (subscript, owner) = (0, 0);
        match &kind {
            // The commands of a substitution are read afresh; plain
            // parentheses are still part of whatever they are in.
            Kind::Shell(shell) => Frame {
                guard: if shell.substitution { None } else { guard },
                in_double: false,
                in_substitution: in_substitution || shell.substitution,
                descriptor,
                subscript,
                owner,
                kind,
            },
            Kind::Double { .. } => {
                Frame { guard, in_double: true, in_substitution, descriptor, subscript, owner, kind }
            }
            Kind::Single => Frame { guard, in_double, in_substitution, descriptor, subscript, owner, kind },
            Kind::Ansi => Frame {
                guard: Some(Unsafe::AnsiQuotes),
                in_double,
                in_substitution,
                descriptor,
                subscript,
                owner,
                kind,
            },
            Kind::Param { word } => {
                let guard = if *word { guard } else { Some(Unsafe::ParameterExpansion) };
                Frame { guard, in_double, in_substitution, descriptor, subscript, owner, kind }
            }
            Kind::Arith { .. } => Frame {
                guard: Some(Unsafe::Arithmetic),
                in_double,
                in_substitution,
                descriptor,
                subscript,
                owner,
                kind,
            },
        }
    }
}

struct Lexer {
    items: Vec<Item>,
    pos: usize,
    out: Vec<Option<Result<Context, Unsafe>>>,
    /// For a hole refused as a place that is evaluated: how an integer
    /// may be written there, if it may (see [`Hole::number`]).
    numbers: Vec<Option<Number>>,
    /// Never empty: the first frame is the script itself.
    stack: Vec<Frame>,
    /// Stand-ins for a frame that is always there (see `top`, `shell_frame`).
    outermost: Frame,
    spare: Shell,
    /// Here-documents announced whose bodies have not started, in all frames.
    pending_heredocs: usize,
    /// The here-document bodies being read, innermost last.
    limits: Vec<Limit>,
    /// The position right after a `$name` or `$1`, if that was just read.
    after_variable: Option<usize>,
    /// The position right after a line continuation, if one was just skipped.
    continued_at: Option<usize>,
    /// Set when the lexer gives up; says after what.
    poison: Option<&'static str>,
}

/// The comparisons whose operands `[[ ... ]]` evaluates as arithmetic.
const BINARY: [&str; 6] = ["-eq", "-ne", "-lt", "-le", "-gt", "-ge"];

/// Variables that one shell or another keeps as a number: what is
/// assigned to them is evaluated as an arithmetic expression. (bash does so
/// for `RANDOM`, `OPTIND` and `HISTCMD`; zsh for most of these.)
const INTEGER_VARIABLES: [&str; 37] = [
    "ARGC",
    "BAUD",
    "COLUMNS",
    "DIRSTACKSIZE",
    "EGID",
    "ERRNO",
    "EUID",
    "FUNCNEST",
    "GID",
    "HISTCMD",
    "HISTFILESIZE",
    "HISTSIZE",
    "KEYTIMEOUT",
    "KSHEGID",
    "KSHGID",
    "KSHUID",
    "LINENO",
    "LINES",
    "LISTMAX",
    "LOGCHECK",
    "MAILCHECK",
    "OPTIND",
    "PERIOD",
    "PGRP",
    "PPID",
    "RANDOM",
    "REPORTMEMORY",
    "REPORTTIME",
    "SAVEHIST",
    "SECONDS",
    "SHLVL",
    "TMOUT",
    "TRY_BLOCK_ERROR",
    "TRY_BLOCK_INTERRUPT",
    "TTYIDLE",
    "UID",
    "USER_ID",
];

/// The name that the assignment word starting with `text` assigns to.
fn assignment_target(text: &str) -> &str {
    let name = text.split('=').next().unwrap_or(text);
    let name = name.strip_suffix('+').unwrap_or(name);
    name.split('[').next().unwrap_or(name)
}

/// Whether `word` is a group of one-letter options, such as `-ri`, with
/// one of `wanted` among them.
fn is_option_with(word: &str, wanted: &[char]) -> bool {
    word.strip_prefix(['-', '+']).is_some_and(|letters| {
        !letters.is_empty() && letters.chars().all(|c| c.is_ascii_alphabetic()) && letters.contains(wanted)
    })
}

fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

fn is_operator(c: char) -> bool {
    matches!(c, ';' | '&' | '|' | '<' | '>' | '(' | ')')
}

/// Characters that make naive scanners (which count parentheses and quotes
/// without understanding comments or here-documents) lose their place.
fn confuses_scanners(c: char) -> bool {
    matches!(c, '(' | ')' | '\'' | '"' | '`' | '\\')
}

const CASE: &str = "a `case` statement that jig cannot follow";

impl Lexer {
    fn run(&mut self) {
        while self.poison.is_none() {
            if self.limits.last().is_some_and(|limit| self.pos >= limit.end) {
                self.heredoc_ends();
                continue;
            }
            let Some(&item) = self.items.get(self.pos) else { break };
            match self.top().kind {
                Kind::Shell(_) => self.shell(item),
                Kind::Double { heredoc } => self.double(item, heredoc),
                Kind::Single => self.single(item),
                Kind::Ansi => self.ansi(item),
                Kind::Param { .. } => self.param(item),
                Kind::Arith { .. } => self.arith(item),
            }
        }
    }

    // ---- helpers ----------------------------------------------------------

    fn top(&self) -> &Frame {
        // The stack is never empty: `pop` leaves the first frame alone.
        self.stack.last().unwrap_or(&self.outermost)
    }

    /// The shell frame on top of the stack. Only shell handlers call this,
    /// and they run with a shell frame on top; should that ever not hold,
    /// a spare frame takes the changes rather than the lexer panicking.
    fn shell_frame(&mut self) -> &mut Shell {
        match self.stack.last_mut() {
            Some(Frame { kind: Kind::Shell(shell), .. }) => shell,
            _ => &mut self.spare,
        }
    }

    /// Where the text being read ends: at the end of the innermost
    /// here-document body, or else of the script.
    fn limit(&self) -> usize {
        self.limits.last().map_or(self.items.len(), |limit| limit.end)
    }

    fn peek(&self, ahead: usize) -> Option<Item> {
        let at = self.pos + ahead;
        if at < self.limit() { self.items.get(at).copied() } else { None }
    }

    fn peek_char(&self, ahead: usize) -> Option<char> {
        match self.peek(ahead) {
            Some(Item::Char(c)) => Some(c),
            _ => None,
        }
    }

    fn set(&mut self, hole: usize, result: Result<Context, Unsafe>) {
        // No value but an integer goes into the target of `>&` or `<&`,
        // however it is quoted there (see `shell` for the integer).
        let result = if result.is_ok() && self.in_descriptor_target() { Err(Unsafe::DescriptorTarget) } else { result };
        if let Some(slot) = self.out.get_mut(hole)
            && slot.is_none()
        {
            *slot = Some(result);
            // Remember it with the word it is part of.
            let owner = self.top().owner;
            if result.is_ok()
                && let Some(Frame { kind: Kind::Shell(shell), .. }) = self.stack.get_mut(owner)
            {
                shell.word_holes.push(hole);
            }
        }
    }

    /// Refuse `hole` for `reason`; `number` says how an integer could be
    /// written there all the same.
    fn refuse(&mut self, hole: usize, reason: Unsafe, number: Option<Number>) {
        if self.out.get(hole).is_some_and(Option::is_none)
            && let Some(slot) = self.numbers.get_mut(hole)
        {
            *slot = number.filter(|_| reason.is_numeric());
        }
        self.set(hole, Err(reason));
    }

    /// Whether the hole at the current position stands in an arithmetic
    /// expression as an operand of its own, so that the name of a variable
    /// can be written there: it does not touch a name, a number, an
    /// expansion or another hole (through a quote either, which
    /// arithmetic takes no notice of), and nothing next to it would
    /// change it (`++`, `--`, `=`, `+=`...), as it would a variable.
    fn is_operand(&self) -> bool {
        let joins = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '#' | '.' | '$' | '@' | '\\' | '`');
        let quote = |item: Option<&Item>| matches!(item, Some(Item::Char('"' | '\'')));
        // What stands before it, looking through one quote.
        let mut at = self.pos;
        if at > 0 && quote(self.items.get(at - 1)) {
            at -= 1;
        }
        match at.checked_sub(1).and_then(|before| self.items.get(before)) {
            Some(Item::Hole(_)) => return false,
            Some(Item::Char(c)) if joins(*c) || matches!(c, '}' | '"' | '\'') => return false,
            _ => {}
        }
        while at > 0 && matches!(self.items.get(at - 1), Some(Item::Char(' ' | '\t'))) {
            at -= 1;
        }
        if at >= 2
            && let (Some(Item::Char(a)), Some(Item::Char(b))) = (self.items.get(at - 1), self.items.get(at - 2))
            && a == b
            && matches!(a, '+' | '-')
        {
            return false;
        }
        // What stands after it, likewise.
        let mut ahead = 1;
        if matches!(self.peek_char(ahead), Some('"' | '\'')) {
            ahead += 1;
        }
        match self.peek(ahead) {
            Some(Item::Hole(_)) => return false,
            Some(Item::Char(c)) if joins(c) || matches!(c, '[' | '(' | '{' | '"' | '\'') => return false,
            _ => {}
        }
        while matches!(self.peek_char(ahead), Some(' ' | '\t')) {
            ahead += 1;
        }
        let (first, second, third) = (self.peek_char(ahead), self.peek_char(ahead + 1), self.peek_char(ahead + 2));
        let Some(first) = first else { return true };
        let doubled = second == Some(first);
        let assigns = match first {
            '=' => second != Some('='),
            '+' | '-' => doubled || second == Some('='),
            '*' | '&' | '|' | '^' => second == Some('=') || (doubled && third == Some('=')),
            '/' | '%' => second == Some('='),
            '<' | '>' => doubled && third == Some('='),
            _ => false,
        };
        !assigns
    }

    /// Whether what is being read is part of the target of `>&` or `<&`.
    fn in_descriptor_target(&self) -> bool {
        let top = self.top();
        top.descriptor || matches!(&top.kind, Kind::Shell(shell) if shell.target && shell.duplicate)
    }

    /// Whether the hole at the current position is the whole target of a
    /// redirection: the word starts with it and ends after it.
    fn is_whole_target(&mut self) -> bool {
        let ends = match self.peek(1) {
            None => true,
            Some(Item::Char(c)) => is_blank(c) || c == '\n' || is_operator(c),
            Some(Item::Hole(_)) => false,
        };
        !self.shell_frame().word.started && ends
    }

    /// Whether the hole at the current position is all there is between
    /// a `[` and a `]`.
    fn is_whole_subscript(&self) -> bool {
        let before = self.pos.checked_sub(1).and_then(|at| self.items.get(at));
        matches!(before, Some(Item::Char('['))) && self.peek_char(1) == Some(']')
    }

    /// Whether the hole at the current position is all that follows the
    /// `=` of an assignment word.
    fn is_whole_value(&self) -> bool {
        let before = self.pos.checked_sub(1).and_then(|at| self.items.get(at));
        let ends = match self.peek(1) {
            None => true,
            Some(Item::Char(c)) => is_blank(c) || c == '\n' || is_operator(c),
            Some(Item::Hole(_)) => false,
        };
        matches!(before, Some(Item::Char('='))) && ends
    }

    fn give_up(&mut self, after: &'static str) {
        if self.poison.is_none() {
            self.poison = Some(after);
        }
    }

    fn push(&mut self, kind: Kind) {
        let frame = Frame::new(kind, self.stack.last(), self.stack.len());
        self.stack.push(frame);
    }

    fn pop(&mut self) {
        if self.stack.len() > 1 {
            self.stack.pop();
        }
    }

    /// The result for a hole in quoted text, which the frame's guard may veto.
    fn quoted_hole(&mut self, hole: usize, context: Context) {
        let reason = match self.top().guard {
            Some(reason) => Some(reason),
            None if self.top().subscript > 0 => Some(Unsafe::Subscript),
            None => None,
        };
        match reason {
            None => self.set(hole, Ok(context)),
            Some(reason) => {
                let number = match reason {
                    // In an expression, quoted or not.
                    Unsafe::Arithmetic if self.is_operand() => Some(Number::Name),
                    // `"$name[...]"`, a subscript in zsh.
                    Unsafe::Subscript if context == Context::DoubleQuoted && self.is_whole_subscript() => {
                        Some(Number::Reference)
                    }
                    _ => None,
                };
                self.refuse(hole, reason, number);
            }
        }
        self.pos += 1;
    }

    /// A newline inside quotes or an expansion, where a here-document that
    /// was announced on the line cannot be placed with confidence.
    fn inner_newline(&mut self) {
        if self.pending_heredocs > 0 {
            self.give_up("a here-document whose first line continues inside quotes or an expansion");
        }
        self.pos += 1;
    }

    // ---- `$` --------------------------------------------------------------

    /// At a `$`. `quoted` says it is directly inside double quotes, where
    /// `$'` and `$"` are nothing special.
    fn dollar(&mut self, quoted: bool) {
        if self.peek_char(1) == Some('\\') && self.peek_char(2) == Some('\n') {
            // The shell removes the backslash and the newline, and `$`
            // then belongs with whatever starts the next line.
            return self.give_up("a `$` directly before a line continuation");
        }
        match self.peek(1) {
            Some(Item::Hole(hole)) => {
                // `$` and the value would form a variable name, `$(`, `${`, `$'`...
                self.set(hole, Err(Unsafe::AfterDollar));
                self.pos += 2;
            }
            Some(Item::Char('(')) => {
                if self.peek_char(2) == Some('(') {
                    self.push(Kind::Arith { depth: 2 });
                    self.pos += 3;
                } else {
                    self.push(Kind::Shell(Shell::new(false, true, true)));
                    self.pos += 2;
                }
            }
            Some(Item::Char('{')) => {
                // `${ command; }` and `${| command; }` run commands (ksh,
                // bash 5.3); their end is not found by looking for `}`.
                if matches!(self.peek_char(2), Some(' ' | '\t' | '\n' | '|')) {
                    self.give_up("`${ ...; }`");
                } else if self.peek_char(2) == Some('(') {
                    // zsh's expansion flags, as in `${(s:}:)name}`, may
                    // contain the brace that would seem to end it.
                    self.give_up("`${(...)...}`");
                } else {
                    let word = self.default_word();
                    self.push(Kind::Param { word: word.is_some() });
                    if let Some((_, true)) = word
                        && let Some(frame) = self.stack.last_mut()
                        && !frame.in_double
                    {
                        frame.guard = frame.guard.or(Some(Unsafe::UnquotedAssignment));
                    }
                    self.pos += 2 + word.map_or(0, |(length, _)| length);
                }
            }
            Some(Item::Char('\'')) if !quoted => {
                if self.top().in_double {
                    self.give_up("`$'` inside an expansion in double quotes");
                } else {
                    self.push(Kind::Ansi);
                    self.pos += 2;
                }
            }
            Some(Item::Char('"')) if !quoted => {
                // A translated string where the shell has those, and `$`
                // before an ordinary string where it has not: what is
                // inside is expanded as in double quotes either way.
                self.push(Kind::Double { heredoc: false });
                self.pos += 2;
            }
            Some(Item::Char('[')) => self.give_up("`$[...]`"),
            Some(Item::Char(c)) if c.is_ascii_digit() => {
                self.pos += 2;
                self.variable_ends();
            }
            // `$?`, `$#`, `$$`... Shells do not agree on what these make
            // of the text after them: zsh reads `$#name` as the length of
            // `$name`, and `$$'...'` as `$` followed by a `$'...'` string.
            // zsh: `$#name` is a length, and `$=name`, `$~name`, `$^name` and
            // `$+name` are `$name` with a twist. A value after them would
            // extend the name just the same.
            Some(Item::Char(c))
                if "#=~^+".contains(c) && self.peek_char(2).is_some_and(|c| c == '_' || c.is_ascii_alphabetic()) =>
            {
                self.pos += 3;
                while self.peek_char(0).is_some_and(|c| c == '_' || c.is_ascii_alphanumeric()) {
                    self.pos += 1;
                }
                self.variable_ends();
            }
            Some(Item::Char(c)) if "?!#*@-$".contains(c) => {
                self.pos += 2;
                if self.peek_char(0) == Some('\\') && self.peek_char(1) == Some('\n') {
                    // The next line starts right after the parameter.
                    return self.give_up("a special parameter directly before a line continuation");
                }
                match self.peek(0) {
                    Some(Item::Hole(hole)) => self.set(hole, Err(Unsafe::AfterParameter)),
                    // zsh takes the second `$` of `$$'`, `$$(`... with what follows.
                    Some(Item::Char('\'' | '"' | '(' | '{' | '[' | '`')) if c == '$' => {
                        self.give_up("`$$` directly before a quote or a parenthesis")
                    }
                    _ => {}
                }
            }
            Some(Item::Char(c)) if c == '_' || c.is_ascii_alphabetic() => {
                self.pos += 2;
                while self.peek_char(0).is_some_and(|c| c == '_' || c.is_ascii_alphanumeric()) {
                    self.pos += 1;
                }
                self.variable_ends();
            }
            _ => self.pos += 1,
        }
    }

    /// At `${`: how many characters after it make up a name (or a
    /// positional parameter) and one of the operators `:-`, `-`, `:=`, `=`,
    /// `:+`, `+`, `:?`, `?`, if that is how the expansion starts. What
    /// follows is then a word that the shell expands in the ordinary way.
    /// With the length, whether the operator assigns the word (`:=`, `=`).
    fn default_word(&self) -> Option<(usize, bool)> {
        let mut at = 2;
        match self.peek_char(at) {
            Some(c) if c.is_ascii_digit() => {
                while self.peek_char(at).is_some_and(|c| c.is_ascii_digit()) {
                    at += 1;
                }
            }
            Some(c) if c == '_' || c.is_ascii_alphabetic() => {
                while self.peek_char(at).is_some_and(|c| c == '_' || c.is_ascii_alphanumeric()) {
                    at += 1;
                }
            }
            _ => return None,
        }
        if self.peek_char(at) == Some(':') {
            at += 1;
        }
        match self.peek_char(at) {
            Some('-' | '+' | '?') => Some((at + 1 - 2, false)),
            Some('=') => Some((at + 1 - 2, true)),
            _ => None,
        }
    }

    /// A `$name` (or `$1`, `$?`...) has just ended at the current position.
    fn variable_ends(&mut self) {
        self.after_variable = Some(self.pos);
        // `$name[...]` is a subscript in zsh.
        if self.peek_char(0) == Some('[') {
            self.open_subscript();
            self.pos += 1;
        }
    }

    fn open_subscript(&mut self) {
        if let Some(frame) = self.stack.last_mut() {
            frame.subscript += 1;
        }
    }

    /// At a `[` or `]` of ordinary text: keep count while in a subscript.
    fn bracket(&mut self, c: char) {
        if let Some(frame) = self.stack.last_mut()
            && frame.subscript > 0
        {
            match c {
                '[' => frame.subscript += 1,
                ']' => frame.subscript -= 1,
                _ => {}
            }
        }
    }

    /// A backslash-newline at the current position is being skipped: what
    /// came before it continues after it.
    fn line_continues(&mut self) {
        let before = self.pos.checked_sub(1).and_then(|at| self.items.get(at).copied());
        let after = self.peek(2);
        let joins_operators =
            matches!((before, after), (Some(Item::Char(a)), Some(Item::Char(b))) if is_operator(a) && is_operator(b));
        if self.after_variable == Some(self.pos) {
            match after {
                // A reference starts with a quote or a `$`, which ends the name.
                Some(Item::Hole(_)) => {}
                Some(Item::Char(c)) if is_blank(c) || c == '\n' => {}
                None => {}
                // The name, or what belongs to it, may go on after the break.
                Some(Item::Char(_)) => return self.give_up("a line continuation directly after a variable"),
            }
        }
        if joins_operators {
            return self.give_up("a line continuation between two operator characters");
        }
        self.pos += 2;
        self.continued_at = Some(self.pos);
    }

    /// At a backquote: skip the command substitution. Its text is not
    /// followed, so holes in it are refused, and if it contains anything
    /// that could hide its closing backquote from some shell, so is
    /// everything after it.
    fn backquote(&mut self) {
        self.pos += 1;
        let mut unclear = false;
        loop {
            match self.peek(0) {
                // Left open at the end of a here-document: as with any
                // other expansion there, what comes after is not trusted.
                None if !self.limits.is_empty() => {
                    return self.give_up("an expansion in a here-document that is not closed within it");
                }
                None => return,
                Some(Item::Char('`')) => {
                    self.pos += 1;
                    break;
                }
                Some(Item::Char(c)) => {
                    let next = self.peek_char(1);
                    unclear |= matches!(c, '\'' | '"' | '\\' | '#')
                        || (c == '$' && matches!(next, Some('(' | '{')))
                        || (c == '<' && next == Some('<'));
                }
                Some(Item::Hole(hole)) => self.set(hole, Err(Unsafe::Backquotes)),
            }
            self.pos += 1;
        }
        if unclear {
            self.give_up("a `...` command substitution that contains quotes, escapes, comments or expansions");
        }
    }

    // ---- quoted text and expansions ---------------------------------------

    /// In `"..."`, or with `heredoc` in the body of a here-document.
    fn double(&mut self, item: Item, heredoc: bool) {
        match item {
            Item::Hole(hole) => self.quoted_hole(hole, Context::DoubleQuoted),
            // The body of a here-document ends where its `Limit` says.
            Item::Char('"' | '\n') if heredoc => self.pos += 1,
            Item::Char('"') => {
                self.pop();
                self.pos += 1;
            }
            Item::Char('\\') => match self.peek(1) {
                Some(Item::Hole(hole)) => {
                    // The backslash would escape the first character of the
                    // value, or the backslash that escapes it.
                    self.set(hole, Err(Unsafe::AfterBackslash));
                    self.pos += 2;
                }
                Some(Item::Char('\n')) => self.line_continues(),
                Some(Item::Char(_)) => self.pos += 2,
                None => self.pos += 1,
            },
            Item::Char('$') => self.dollar(true),
            Item::Char('`') => self.backquote(),
            Item::Char('\n') => self.inner_newline(),
            Item::Char(c) => {
                self.bracket(c);
                self.pos += 1;
            }
        }
    }

    fn single(&mut self, item: Item) {
        match item {
            Item::Hole(hole) => self.quoted_hole(hole, Context::SingleQuoted),
            Item::Char('\'') => {
                self.pop();
                self.pos += 1;
            }
            Item::Char('\n') => self.inner_newline(),
            Item::Char(_) => self.pos += 1,
        }
    }

    fn ansi(&mut self, item: Item) {
        match item {
            Item::Hole(hole) => {
                self.set(hole, Err(Unsafe::AnsiQuotes));
                self.pos += 1;
            }
            Item::Char('\'') => {
                self.pop();
                self.pos += 1;
            }
            Item::Char('\\') => match self.peek(1) {
                // Shells without `$'...'` end the string at this quote.
                Some(Item::Char('\'')) => self.give_up("`\\'` inside `$'...'`"),
                Some(Item::Hole(hole)) => {
                    self.set(hole, Err(Unsafe::AnsiQuotes));
                    self.pos += 2;
                }
                Some(Item::Char(_)) => self.pos += 2,
                None => self.pos += 1,
            },
            Item::Char('\n') => self.inner_newline(),
            Item::Char(_) => self.pos += 1,
        }
    }

    fn param(&mut self, item: Item) {
        match item {
            Item::Hole(hole) => {
                match self.top().guard {
                    // The word of a default inside an expression is
                    // part of the expression.
                    Some(reason) => {
                        let number = (reason == Unsafe::Arithmetic && self.is_operand()).then_some(Number::Name);
                        self.refuse(hole, reason, number);
                    }
                    None if self.top().in_double => self.set(hole, Ok(Context::DoubleQuoted)),
                    // Part of a word, and one word whatever it holds.
                    None => self.set(hole, Ok(Context::Word(WordFlags { glued: true, assignment: true }))),
                }
                self.pos += 1;
            }
            Item::Char('}') => {
                self.pop();
                self.pos += 1;
            }
            Item::Char('$') => self.dollar(false),
            Item::Char('"') => {
                self.push(Kind::Double { heredoc: false });
                self.pos += 1;
            }
            Item::Char('\'') => {
                // Whether this quotes depends on the shell when the
                // expansion is itself inside double quotes.
                if self.top().in_double {
                    self.give_up("a single quote inside `${...}` inside double quotes");
                } else {
                    self.push(Kind::Single);
                    self.pos += 1;
                }
            }
            Item::Char('\\') => self.give_up("a backslash inside `${...}`"),
            Item::Char('`') => self.backquote(),
            Item::Char('\n') => self.inner_newline(),
            Item::Char(_) => self.pos += 1,
        }
    }

    fn arith(&mut self, item: Item) {
        match item {
            Item::Hole(hole) => {
                let number = self.is_operand().then_some(Number::Name);
                self.refuse(hole, Unsafe::Arithmetic, number);
                self.pos += 1;
            }
            Item::Char('(') => {
                if let Some(Frame { kind: Kind::Arith { depth }, .. }) = self.stack.last_mut() {
                    *depth += 1;
                }
                self.pos += 1;
            }
            Item::Char(')') => {
                let depth = match self.stack.last_mut() {
                    Some(Frame { kind: Kind::Arith { depth }, .. }) => {
                        *depth = depth.saturating_sub(1);
                        *depth
                    }
                    _ => 0,
                };
                if depth <= 1 {
                    // Only `))` ends it; anything else means this was not
                    // arithmetic after all (`$((cmd); cmd)`).
                    if self.peek_char(1) == Some(')') {
                        self.pop();
                        self.pos += 2;
                    } else {
                        self.give_up("`((` that is not closed by `))`");
                    }
                } else {
                    self.pos += 1;
                }
            }
            Item::Char('$') => self.dollar(false),
            Item::Char('"') => {
                self.push(Kind::Double { heredoc: false });
                self.pos += 1;
            }
            Item::Char('\'') => self.give_up("a single quote inside an arithmetic expression"),
            Item::Char('\\') => match self.peek(1) {
                Some(Item::Hole(hole)) => {
                    self.set(hole, Err(Unsafe::AfterBackslash));
                    self.pos += 2;
                }
                Some(Item::Char(_)) => self.pos += 2,
                None => self.pos += 1,
            },
            Item::Char('`') => self.backquote(),
            Item::Char('\n') => self.inner_newline(),
            Item::Char(_) => self.pos += 1,
        }
    }

    // ---- commands ---------------------------------------------------------

    fn shell(&mut self, item: Item) {
        // (The `)` that closes the frame is not something in it.)
        if !matches!(item, Item::Char(' ' | '\t' | '\n' | ')')) {
            self.shell_frame().blank = false;
        }
        let shell = self.shell_frame();
        if shell.glued && !shell.array {
            match item {
                Item::Hole(hole) => {
                    self.set(hole, Err(Unsafe::PatternParentheses));
                    self.shell_frame().word.opaque();
                    self.pos += 1;
                    return;
                }
                // zsh takes these as part of the pattern, where other
                // shells see the end of a line or the start of a comment.
                Item::Char('\n' | '#') => {
                    return self.give_up("a line break or a `#` inside the parentheses of a pattern");
                }
                Item::Char(_) => {}
            }
        }
        if self.shell_frame().array && matches!(item, Item::Char(';' | '&' | '|' | '<' | '>' | '(')) {
            // A syntax error in bash, and one with a twist: instead of
            // stopping, bash drops the rest of the line and goes on with
            // the next one, in whatever quoting state it is then.
            return self.give_up("an array assignment with an operator character in it");
        }
        match item {
            Item::Hole(hole) => {
                let (guard, in_subscript) = (self.top().guard, self.top().subscript > 0);
                match (guard, self.evaluated_word()) {
                    (Some(reason), _) => self.set(hole, Err(reason)),
                    (None, _) if in_subscript => {
                        let number = self.is_whole_subscript().then_some(Number::Reference);
                        self.refuse(hole, Unsafe::Subscript, number);
                    }
                    (None, Some(reason)) => {
                        let number = match reason {
                            // An argument of `let`.
                            Unsafe::Arithmetic => self.is_operand().then_some(Number::Name),
                            // A word of its own.
                            Unsafe::ArithmeticTest | Unsafe::RepeatCount => {
                                (!self.word_flags().glued).then_some(Number::Word)
                            }
                            Unsafe::IntegerVariable => self.is_whole_value().then_some(Number::Word),
                            _ => None,
                        };
                        self.refuse(hole, reason, number);
                    }
                    (None, None) if self.in_descriptor_target() => {
                        // The number of a file descriptor, as a word of
                        // its own; not inside `$(...)`, where it is an
                        // argument of some command.
                        let shell = self.shell_frame();
                        let own = shell.target && shell.duplicate && self.is_whole_target();
                        self.refuse(hole, Unsafe::DescriptorTarget, own.then_some(Number::Word));
                    }
                    (None, None) => {
                        let flags = self.word_flags();
                        self.set(hole, Ok(Context::Word(flags)));
                    }
                }
                self.shell_frame().word.opaque();
                self.pos += 1;
            }
            Item::Char(c) if is_blank(c) => {
                self.end_word();
                self.pos += 1;
            }
            Item::Char('\n') => {
                self.end_word();
                self.pos += 1;
                self.newline();
            }
            Item::Char('\\') => match self.peek(1) {
                Some(Item::Hole(hole)) => {
                    // The backslash would escape the quote that opens the
                    // value, leaving the rest of it unquoted.
                    self.set(hole, Err(Unsafe::AfterBackslash));
                    self.shell_frame().word.opaque();
                    self.pos += 2;
                }
                // A line continuation is not part of any word.
                Some(Item::Char('\n')) => self.line_continues(),
                Some(Item::Char(_)) => {
                    self.shell_frame().word.opaque();
                    self.pos += 2;
                }
                None => self.pos += 1,
            },
            Item::Char(quote @ ('\'' | '"')) => {
                let evaluated = self.evaluated_word();
                self.shell_frame().word.opaque();
                self.push(if quote == '"' { Kind::Double { heredoc: false } } else { Kind::Single });
                if let Some(frame) = self.stack.last_mut() {
                    // Quoted or not, the word is evaluated.
                    frame.guard = frame.guard.or(evaluated);
                }
                self.pos += 1;
            }
            Item::Char('`') => {
                self.shell_frame().word.opaque();
                self.backquote();
            }
            Item::Char('$') => {
                let evaluated = self.evaluated_word();
                self.shell_frame().word.opaque();
                let depth = self.stack.len();
                self.dollar(false);
                // `$"..."` or `${name:-...}` in a word that is evaluated is
                // evaluated with it; the commands of `$(...)` are not.
                if self.stack.len() > depth
                    && let Some(frame) = self.stack.last_mut()
                    && !matches!(frame.kind, Kind::Shell(_))
                {
                    frame.guard = frame.guard.or(evaluated);
                }
            }
            Item::Char('#') if !self.shell_frame().word.started => {
                // zsh reads `(#...)` as flags of a glob pattern, not a comment.
                if matches!(self.pos.checked_sub(1).and_then(|at| self.items.get(at)), Some(Item::Char('('))) {
                    self.give_up("`(#`");
                } else {
                    self.comment();
                }
            }
            Item::Char(';') => self.semicolon(),
            Item::Char(c @ ('&' | '|')) => {
                self.end_word();
                self.pos += 1;
                if self.peek_char(0) == Some(c) {
                    self.pos += 1;
                }
                match self.shell_frame().cases.last() {
                    // `|` separates the patterns of one clause.
                    Some(Case::InPattern { .. }) if c == '|' => {}
                    Some(Case::Subject | Case::ExpectIn | Case::PatternStart | Case::InPattern { .. }) => {
                        self.give_up(CASE)
                    }
                    _ => self.shell_frame().command = true,
                }
            }
            Item::Char(c @ ('<' | '>')) => self.redirect(c),
            Item::Char('(') => self.open_paren(),
            Item::Char(')') => self.close_paren(),
            Item::Char(c) => {
                // `name[` starts the subscript of an array element, as in
                // `name[1]=value`; so does `[` at the start of a word in an
                // array assignment, as in `name=([1]=value)`.
                let in_subscript = self.top().subscript > 0;
                let shell = self.shell_frame();
                let word = &shell.word;
                if c == '[' && !in_subscript && ((word.plain && is_name(&word.text)) || (shell.array && !word.started))
                {
                    self.open_subscript();
                } else {
                    self.bracket(c);
                }
                self.shell_frame().word.push(c);
                self.pos += 1;
            }
        }
    }

    /// Why the shell evaluates the word being read, if it does, whether
    /// the word is quoted or not:
    ///
    /// - it is an operand that `[[ ... ]]` evaluates as arithmetic because
    ///   of the operator before it: the right-hand side of `-eq` and its
    ///   kin, or what `-v` or `-t` tests (the left-hand side is dealt with
    ///   when the operator is read; see `end_word`);
    /// - it is the count of a `repeat` loop, or an argument of `let`;
    /// - it assigns to a variable that is kept as a number.
    fn evaluated_word(&mut self) -> Option<Unsafe> {
        let shell = self.shell_frame();
        // The word before this one is the operator.
        let operator = shell.last_word.as_str();
        if shell.double_bracket {
            if BINARY.contains(&operator) || operator == "-t" {
                // (What `-t` tests is the number of a file descriptor,
                // which zsh evaluates.)
                return Some(Unsafe::ArithmeticTest);
            }
            if operator == "-v" {
                return Some(Unsafe::NameTest);
            }
        }
        // The word that names the command is still to come: what the
        // command before this one was is nothing to this word.
        let start = shell.command || shell.prefix;
        if !start {
            if shell.repeat {
                return Some(Unsafe::RepeatCount);
            }
            if shell.evaluates {
                return Some(Unsafe::Arithmetic);
            }
            if shell.names {
                return Some(Unsafe::VariableName);
            }
        }
        if shell.word.assignment {
            // An assignment that the shell makes, or that `export` and its
            // kin make; not an argument of some other command.
            if !start && shell.references {
                return Some(Unsafe::VariableName);
            }
            let special = INTEGER_VARIABLES.contains(&assignment_target(&shell.word.text));
            if (!start && shell.integers) || ((start || shell.declaring) && special) {
                return Some(Unsafe::IntegerVariable);
            }
        } else if !start && shell.declaring {
            // Not `name=value`: a name, or part of one.
            return Some(Unsafe::VariableName);
        }
        None
    }

    /// The flags for a hole in word position, from what surrounds it.
    fn word_flags(&mut self) -> WordFlags {
        #[derive(PartialEq)]
        enum Side {
            Blank,
            Operator(char),
            Text,
        }
        let side = |item: Option<Item>| match item {
            None => Side::Blank,
            Some(Item::Char(c)) if is_blank(c) || c == '\n' => Side::Blank,
            Some(Item::Char(c)) if is_operator(c) => Side::Operator(c),
            Some(_) => Side::Text,
        };
        let left = if self.continued_at == Some(self.pos) {
            // Whatever was before the line continuation touches the hole.
            Side::Text
        } else {
            side(self.pos.checked_sub(1).and_then(|at| self.items.get(at).copied()))
        };
        let right = side(self.peek(1));
        let glued = match (&left, &right) {
            (Side::Text, _) | (_, Side::Text) => true,
            // An empty `()` is the one pair of operators that nothing is
            // made of by leaving the space between them empty.
            (Side::Operator('('), Side::Operator(')')) => false,
            (Side::Operator(_), Side::Operator(_)) => true,
            _ => false,
        };
        WordFlags { glued, assignment: self.shell_frame().word.assignment }
    }

    /// The word being read is complete: note what it means for what follows.
    fn end_word(&mut self) {
        // A subscript does not outlast its word.
        if let Some(frame) = self.stack.last_mut() {
            frame.subscript = 0;
        }
        let shell = self.shell_frame();
        if !shell.word.started {
            return;
        }
        let word = std::mem::take(&mut shell.word);
        shell.last_word = if word.plain { word.text.clone() } else { String::new() };
        // The count of a `repeat` is one word, and so is the target of a
        // redirection.
        let counted = std::mem::take(&mut shell.repeat);
        let target = std::mem::take(&mut shell.target);
        shell.duplicate = false;
        // The holes of the word before this one, then of this one.
        let before = std::mem::replace(&mut shell.last_word_holes, std::mem::take(&mut shell.word_holes));
        if shell.double_bracket && BINARY.contains(&shell.last_word.as_str()) {
            // The word before this operator is evaluated as arithmetic.
            for hole in before {
                if let (Some(slot), Some(number)) = (self.out.get_mut(hole), self.numbers.get_mut(hole)) {
                    // An integer can stand there as a word of its own.
                    *number = match slot {
                        Some(Ok(Context::Word(flags))) if !flags.glued => Some(Number::Word),
                        _ => None,
                    };
                    *slot = Some(Err(Unsafe::ArithmeticTest));
                }
            }
        }
        let shell = self.shell_frame();
        let plain = |text: &str| word.plain && word.text == text;
        let mut unclear = false;
        match shell.cases.last().copied() {
            Some(Case::Subject) => shell.set_case(Case::ExpectIn),
            Some(Case::ExpectIn) => {
                if plain("in") {
                    shell.set_case(Case::PatternStart);
                } else {
                    unclear = true;
                }
            }
            Some(Case::PatternStart) => {
                if plain("esac") {
                    shell.cases.pop();
                    shell.command = false;
                } else {
                    shell.set_case(Case::InPattern { paren: false });
                }
            }
            Some(Case::InPattern { .. }) => {}
            Some(Case::Body) | None => {
                let was_command = shell.command;
                let was_prefix = was_command || shell.prefix;
                // After the count of a `repeat` comes the command to repeat.
                shell.command = counted;
                if target {
                    // Not a word of the command: an assignment may still
                    // follow it, though a reserved word may not.
                    shell.prefix = was_prefix;
                    return;
                }
                shell.prefix = was_prefix && word.assignment;
                if was_prefix && !word.assignment {
                    // The word that names the command: what the command
                    // before this one was is over.
                    shell.evaluates = false;
                    shell.names = false;
                    shell.declaring = false;
                    shell.integers = false;
                    shell.references = false;
                    if word.plain {
                        match word.text.as_str() {
                            "let" => shell.evaluates = true,
                            "unset" => shell.names = true,
                            "declare" | "typeset" | "local" | "export" | "readonly" => shell.declaring = true,
                            "integer" | "float" => {
                                shell.declaring = true;
                                shell.integers = true;
                            }
                            _ => {}
                        }
                    }
                } else if !was_prefix && shell.declaring && word.plain {
                    shell.integers |= is_option_with(&word.text, &['i', 'E', 'F']);
                    shell.references |= is_option_with(&word.text, &['n']);
                }
                if word.plain && word.text == "]]" {
                    shell.double_bracket = false;
                }
                if std::mem::take(&mut shell.function_name) || word.function {
                    // The body of a function is a command.
                    shell.command = true;
                } else if was_command && word.plain {
                    match word.text.as_str() {
                        "case" => shell.cases.push(Case::Subject),
                        "esac" => {
                            if shell.cases.last() == Some(&Case::Body) {
                                shell.cases.pop();
                            }
                        }
                        "if" | "then" | "else" | "elif" | "do" | "while" | "until" | "!" | "{" | "time" | "coproc" => {
                            shell.command = true
                        }
                        "function" => shell.function_name = true,
                        "[[" => shell.double_bracket = true,
                        "repeat" => shell.repeat = true,
                        _ => {}
                    }
                }
            }
        }
        if unclear {
            self.give_up(CASE);
        }
    }

    /// After a newline that ends a command line.
    fn newline(&mut self) {
        let pending = self.pending_heredocs;
        let shell = self.shell_frame();
        if matches!(shell.cases.last(), Some(Case::Subject | Case::InPattern { .. })) {
            return self.give_up(CASE);
        }
        shell.command = true;
        if pending == 0 {
            return;
        }
        if pending > shell.heredocs.len() {
            return self.give_up("a here-document that starts inside `(...)` and ends outside it");
        }
        let mut heredocs = std::mem::take(&mut shell.heredocs);
        self.pending_heredocs -= heredocs.len();
        heredocs.reverse();
        self.heredocs(heredocs);
    }

    /// Start on the bodies of the here-documents in `rest` (last first),
    /// which begin at the current position. A body whose delimiter was
    /// quoted is skipped: nothing expands in it, so a hole there is
    /// refused. Any other body is read like the inside of double quotes,
    /// and what remains of `rest` waits until it ends (see `heredoc_ends`).
    fn heredocs(&mut self, mut rest: Vec<Heredoc>) {
        while let Some(heredoc) = rest.pop() {
            let Some((end, after)) = self.heredoc_extent(&heredoc) else { return };
            if heredoc.quoted {
                for at in self.pos..end {
                    if let Some(Item::Hole(hole)) = self.items.get(at).copied() {
                        self.set(hole, Err(Unsafe::QuotedHeredoc));
                    }
                }
                self.pos = after;
                continue;
            }
            if self.limits.len() >= MAX_HEREDOC_NESTING {
                return self.give_up("here-documents nested many levels deep");
            }
            self.push(Kind::Double { heredoc: true });
            let depth = self.stack.len();
            if let Some(frame) = self.stack.last_mut() {
                // The body is not part of any word of the command.
                frame.owner = depth - 1;
            }
            self.limits.push(Limit { end, after, depth, rest });
            return;
        }
    }

    /// Where the body of `heredoc`, which starts at the current position,
    /// ends, and where the script goes on after its delimiter line. `None`
    /// when the lexer gave up over it.
    fn heredoc_extent(&mut self, heredoc: &Heredoc) -> Option<(usize, usize)> {
        let bound = self.limit();
        let in_substitution = self.top().in_substitution;
        let mut at = self.pos;
        while at < bound {
            let start = at;
            let mut line = String::new();
            let mut hole = false;
            // The line ends in a backslash (and not in a hole after one).
            let mut continued = false;
            while at < bound {
                match self.items.get(at).copied() {
                    Some(Item::Char('\n')) | None => break,
                    Some(Item::Char(c)) => {
                        line.push(c);
                        continued = c == '\\';
                    }
                    Some(Item::Hole(_)) => {
                        hole = true;
                        continued = false;
                    }
                }
                at += 1;
            }
            // After the newline, if the text does not end here.
            at = (at + 1).min(bound);
            let candidate = if heredoc.strip_tabs { line.trim_start_matches('\t') } else { line.as_str() };
            // A line with a hole holds a reference to a variable, which no
            // delimiter does.
            if !hole && candidate == heredoc.delimiter {
                return Some((start, at));
            }
            if !heredoc.quoted && continued {
                // The next line is joined to this one, so it cannot be the
                // delimiter even if it looks like it.
                self.give_up("a here-document with a line ending in a backslash");
                return None;
            }
            if in_substitution && line.chars().any(confuses_scanners) {
                self.give_up("a here-document inside `$(...)` that contains quotes or parentheses");
                return None;
            }
        }
        // No delimiter line: the document runs to the end of the text.
        Some((bound, bound))
    }

    /// The position has reached the end of the here-document body that is
    /// being read: go on after its delimiter line, with the next
    /// here-document of the same line if there is one.
    fn heredoc_ends(&mut self) {
        let Some(limit) = self.limits.pop() else { return };
        if self.stack.len() != limit.depth || self.pos > limit.end {
            return self.give_up("an expansion in a here-document that is not closed within it");
        }
        self.pop();
        self.pos = limit.after;
        self.heredocs(limit.rest);
    }

    /// At a `#` that starts a comment: skip to the end of the line.
    fn comment(&mut self) {
        let in_substitution = self.top().in_substitution;
        let mut confusing = false;
        while let Some(item) = self.peek(0) {
            match item {
                Item::Char('\n') => break,
                Item::Char(c) => confusing |= confuses_scanners(c),
                // The reference written here has balanced quotes and no
                // parentheses, so it does not mislead a shell that scans
                // the comment of a `$(...)` as if it were code.
                Item::Hole(hole) => self.set(hole, Ok(Context::Comment)),
            }
            self.pos += 1;
        }
        if in_substitution && confusing {
            self.give_up("a comment inside `$(...)` that contains quotes or parentheses");
        }
    }

    fn semicolon(&mut self) {
        self.end_word();
        self.pos += 1;
        // `;;`, `;&` and `;;&` end a clause of a `case`.
        let mut terminator = false;
        if self.peek_char(0) == Some(';') {
            terminator = true;
            self.pos += 1;
        }
        if self.peek_char(0) == Some('&') {
            terminator = true;
            self.pos += 1;
        }
        if self.peek_char(0) == Some('|') {
            // zsh's `;|` ends a clause too; elsewhere it is an error.
            return self.give_up("`;|`");
        }
        let shell = self.shell_frame();
        match shell.cases.last().copied() {
            Some(Case::Body) if terminator => shell.set_case(Case::PatternStart),
            Some(Case::Body) | None => shell.command = true,
            Some(_) => self.give_up(CASE),
        }
    }

    /// At `<` or `>`: a redirection, a here-document or a process substitution.
    fn redirect(&mut self, c: char) {
        let shell = self.shell_frame();
        if shell.word.plain && shell.word.text.bytes().all(|b| b.is_ascii_digit()) {
            // A number directly before the operator is a file descriptor,
            // not a word of the command. If it was the target of a
            // redirection (`>&2<<EOF`), that target is over with it.
            shell.word = Word::default();
            shell.target = false;
        } else {
            self.end_word();
        }
        self.shell_frame().duplicate = false;
        if matches!(
            self.shell_frame().cases.last(),
            Some(Case::Subject | Case::ExpectIn | Case::PatternStart | Case::InPattern { .. })
        ) {
            return self.give_up(CASE);
        }
        self.pos += 1;
        if c == '<' && self.peek_char(0) == Some('<') {
            if self.peek_char(1) == Some('<') {
                // A here-string: an ordinary word follows.
                self.pos += 2;
                self.shell_frame().target = true;
                return;
            }
            self.pos += 1;
            return self.heredoc_start();
        }
        match self.peek_char(0) {
            Some('(') => {
                // `<(...)` and `>(...)`: a word of the command.
                self.shell_frame().word.opaque();
                self.push(Kind::Shell(Shell::new(false, true, true)));
                self.pos += 1;
                return;
            }
            Some('&') => {
                self.shell_frame().duplicate = true;
                self.pos += 1;
            }
            Some('|' | '>') => self.pos += 1,
            _ => {}
        }
        self.shell_frame().target = true;
    }

    /// After `<<`: read the delimiter and remember the here-document.
    fn heredoc_start(&mut self) {
        const DELIMITER: &str = "a here-document whose delimiter jig cannot read";
        let strip_tabs = self.peek_char(0) == Some('-');
        if strip_tabs {
            self.pos += 1;
        }
        while self.peek_char(0).is_some_and(is_blank) {
            self.pos += 1;
        }
        let mut delimiter = String::new();
        let mut quoted = false;
        loop {
            match self.peek(0) {
                None => break,
                Some(Item::Char(c)) if is_blank(c) || c == '\n' || is_operator(c) => break,
                Some(Item::Hole(_)) | Some(Item::Char('$' | '`')) => return self.give_up(DELIMITER),
                Some(Item::Char(quote @ ('\'' | '"'))) => {
                    quoted = true;
                    self.pos += 1;
                    loop {
                        match self.peek(0) {
                            Some(Item::Char(c)) if c == quote => break,
                            Some(Item::Char(c)) if c == '\n' || (quote == '"' && matches!(c, '$' | '`' | '\\')) => {
                                return self.give_up(DELIMITER);
                            }
                            Some(Item::Char(c)) => delimiter.push(c),
                            Some(Item::Hole(_)) | None => return self.give_up(DELIMITER),
                        }
                        self.pos += 1;
                    }
                    self.pos += 1;
                }
                Some(Item::Char('\\')) => match self.peek_char(1) {
                    Some(c) if c != '\n' => {
                        quoted = true;
                        delimiter.push(c);
                        self.pos += 2;
                    }
                    _ => return self.give_up(DELIMITER),
                },
                Some(Item::Char(c)) => {
                    delimiter.push(c);
                    self.pos += 1;
                }
            }
        }
        if delimiter.is_empty() {
            return self.give_up(DELIMITER);
        }
        self.shell_frame().heredocs.push(Heredoc { delimiter, quoted, strip_tabs });
        self.pending_heredocs += 1;
    }

    fn open_paren(&mut self) {
        if self.shell_frame().double_bracket {
            // Between `[[` and `]]` parentheses group tests (or are part
            // of a pattern): the words in them are operands like any other.
            self.end_word();
            self.pos += 1;
            return;
        }
        let shell = self.shell_frame();
        let glued = shell.word.started;
        match shell.cases.last().copied() {
            // The optional `(` before a pattern list.
            Some(Case::PatternStart) if !glued => {
                shell.set_case(Case::InPattern { paren: true });
                self.pos += 1;
                return;
            }
            // zsh groups alternatives in patterns with parentheses, where
            // other shells see the end of the pattern.
            Some(Case::Subject | Case::ExpectIn | Case::PatternStart | Case::InPattern { .. }) => {
                return self.give_up(CASE);
            }
            _ => {}
        }
        shell.word.opaque();
        if self.peek_char(1) == Some('(') {
            // `((` is arithmetic wherever a shell can make it so: bash
            // reads `!((...))` as a negated arithmetic command.
            self.push(Kind::Arith { depth: 2 });
            self.pos += 2;
        } else {
            // A subshell, or parentheses that are part of a word: a
            // function definition, an array, a glob. Either way a reserved
            // word may follow (`!(case ...)` is a negated subshell in bash).
            let mut inner = Shell::new(false, false, true);
            inner.glued = glued;
            inner.array = glued && self.shell_frame().word.assignment;
            let pattern = inner.glued && !inner.array;
            self.push(Kind::Shell(inner));
            if pattern && let Some(frame) = self.stack.last_mut() {
                // Quoted text in the parentheses of a pattern is part of
                // the pattern too.
                frame.guard = frame.guard.or(Some(Unsafe::PatternParentheses));
            }
            self.pos += 1;
        }
    }

    fn close_paren(&mut self) {
        self.end_word();
        if self.poison.is_some() {
            return;
        }
        if self.shell_frame().double_bracket {
            self.pos += 1;
            return;
        }
        let after = self.peek(1);
        let in_substitution = self.top().in_substitution;
        let shell = self.shell_frame();
        match shell.cases.last().copied() {
            Some(Case::InPattern { paren }) => {
                if in_substitution && !paren {
                    // Shells that find the end of `$(...)` by counting
                    // parentheses (bash before version 4) stop here.
                    return self.give_up(
                        "a `case` pattern ending in an unmatched `)` inside `$(...)`; write it as `(pattern)`",
                    );
                }
                if paren && !matches!(after, None | Some(Item::Char(' ' | '\t' | '\n'))) {
                    return self.give_up(CASE);
                }
                shell.set_case(Case::Body);
                shell.command = true;
                self.pos += 1;
                return;
            }
            Some(Case::Subject | Case::ExpectIn | Case::PatternStart) => return self.give_up(CASE),
            Some(Case::Body) | None => {}
        }
        if shell.base {
            // Nothing to close: a syntax error in every shell.
            self.pos += 1;
            return;
        }
        if !shell.cases.is_empty() {
            return self.give_up(CASE);
        }
        if !shell.heredocs.is_empty() {
            return self.give_up("a here-document that starts inside `(...)` and ends outside it");
        }
        // An empty `()` belongs to a function definition.
        let function = shell.blank;
        self.pop();
        self.pos += 1;
        if function && let Some(Frame { kind: Kind::Shell(parent), .. }) = self.stack.last_mut() {
            if parent.word.started {
                parent.word.function = true;
            } else {
                // `name ()`: the name is a word of its own.
                parent.command = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORD: Context = Context::Word(WordFlags { glued: false, assignment: false });
    const GLUED: Context = Context::Word(WordFlags { glued: true, assignment: false });
    /// The word of `${name:-word}` outside double quotes.
    const DEFAULT: Context = Context::Word(WordFlags { glued: true, assignment: true });
    const DQ: Context = Context::DoubleQuoted;
    const SQ: Context = Context::SingleQuoted;

    /// Classify a script written with `@@` where the holes are.
    fn contexts(script: &str) -> Vec<Result<Context, Unsafe>> {
        let mut pieces = Vec::new();
        for (index, text) in script.split("@@").enumerate() {
            if index > 0 {
                pieces.push(Piece::Hole);
            }
            pieces.push(Piece::Text(text));
        }
        classify(&pieces)
    }

    fn one(script: &str) -> Result<Context, Unsafe> {
        let all = contexts(script);
        assert_eq!(all.len(), 1, "{script}");
        all[0]
    }

    /// Ignoring the word flags.
    fn kind(result: Result<Context, Unsafe>) -> Result<Context, Unsafe> {
        result.map(|context| match context {
            Context::Word(_) => WORD,
            other => other,
        })
    }

    fn kinds(script: &str) -> Vec<Result<Context, Unsafe>> {
        contexts(script).into_iter().map(kind).collect()
    }

    fn unclear(result: Result<Context, Unsafe>) -> bool {
        matches!(result, Err(Unsafe::Unclear(_)))
    }

    #[test]
    fn word_position() {
        assert_eq!(one("echo @@"), Ok(WORD));
        assert_eq!(one("@@"), Ok(WORD));
        assert_eq!(one("echo @@ more"), Ok(WORD));
        assert_eq!(one("a; b && c @@\n"), Ok(WORD));
        assert_eq!(one("echo a\necho @@\n"), Ok(WORD));
        assert_eq!(one("if true; then echo @@; fi"), Ok(WORD));
        assert_eq!(one("f() { echo @@; }"), Ok(WORD));
        assert_eq!(one("for x in a b; do echo @@; done"), Ok(WORD));
        assert_eq!(kind(one("(cd /; echo @@)")), Ok(WORD));
        assert_eq!(kind(one("echo a | grep @@ | wc")), Ok(WORD));
        assert_eq!(kinds("echo @@ @@ @@"), [Ok(WORD); 3]);
    }

    #[test]
    fn glued_holes() {
        for script in ["--opt=@@", "@@/file", "pre@@post", "echo pre@@", "echo @@post", "@@@@", "a;@@;b", "<@@<EOF"] {
            for result in contexts(script) {
                let Ok(Context::Word(flags)) = result else { panic!("{script}: {result:?}") };
                assert!(flags.glued, "{script}");
            }
        }
        // Alone between blanks, or in an otherwise empty pair of parentheses.
        for script in ["echo @@ x", "@@", "\t@@\n", "arr=(@@)", "( @@ )", "(@@ )", "x=$(@@)"] {
            let Ok(Context::Word(flags)) = one(script) else { panic!("{script}") };
            assert!(!flags.glued, "{script}");
        }
        assert_eq!(one("echo pre@@"), Ok(GLUED));
    }

    /// A reference is a quoted word wherever it stands, so the places where
    /// a bare value used to need quoting are words like any other.
    #[test]
    fn places_that_need_nothing_special_any_more() {
        for script in [
            "echo @@>out",
            "echo @@<in",
            "echo 2@@>out",
            "echo $dir@@",
            "echo $1@@",
            "echo $dir:@@",
            "@@=1 cmd",
            "@@+=1",
            "[[ @@ == x ]]",
            "if [[ -n @@ ]]; then :; fi",
            "echo $dir\\\n@@",
            "echo @@\\\n>out",
            "if @@; then :; fi",
        ] {
            assert_eq!(kind(one(script)), Ok(WORD), "{script}");
        }
        // After a variable inside double quotes: `${...}` ends the name.
        for script in ["echo \"$dir@@\"", "echo \"$1@@\"", "echo \"$HOME:@@\"", "echo \"$HOME\\\n@@\""] {
            assert_eq!(one(script), Ok(DQ), "{script}");
        }
        // zsh's other ways to spell a variable end the same way.
        for variable in ["$=dir", "$~dir", "$^dir", "$+dir", "$#dir"] {
            assert_eq!(one(&format!("echo \"{variable}@@\"")), Ok(DQ), "{variable}");
        }
        // `$"..."` is double quotes, with or without a translation.
        assert_eq!(one("echo $\"a @@\""), Ok(DQ));
        // A comment is a comment inside `$(...)` too.
        assert_eq!(one("x=$(echo a # @@\n)"), Ok(Context::Comment));
    }

    #[test]
    fn assignment_words() {
        let assignment = |script: &str| match one(script) {
            Ok(Context::Word(flags)) => flags.assignment,
            other => panic!("{script}: {other:?}"),
        };
        assert!(assignment("x=@@"));
        assert!(assignment("x=a@@"));
        assert!(assignment("x=\"a\"@@"));
        assert!(assignment("x+=@@"));
        assert!(assignment("arr[0]=@@"));
        assert!(assignment("FOO_1=@@ cmd"));
        assert!(assignment("export x=@@"));
        assert!(!assignment("--opt=@@"));
        assert!(!assignment("x @@"));
        assert!(!assignment("=@@"));
        assert!(!assignment("1x=@@"));
        assert!(!assignment("x=1 @@"));
        assert!(!assignment("arr=(@@)"));
    }

    #[test]
    fn double_quotes() {
        assert_eq!(one("echo \"@@\""), Ok(DQ));
        assert_eq!(one("echo \"to @@ now\""), Ok(DQ));
        assert_eq!(one("echo pre\"@@\"post"), Ok(DQ));
        assert_eq!(one("echo \"a 'b @@ c' d\""), Ok(DQ));
        assert_eq!(one("echo \"line one\nline @@\""), Ok(DQ));
        assert_eq!(one("echo \"\\\" @@\""), Ok(DQ));
        assert_eq!(one("echo \"\\\\\" @@"), Ok(WORD));
        assert_eq!(one("echo \"$x and @@\""), Ok(DQ));
        assert_eq!(one("echo \"${x} @@\""), Ok(DQ));
        assert_eq!(one("echo \"$x\"@@"), Ok(GLUED));
        assert_eq!(one("echo \"a # not a comment @@\""), Ok(DQ));
        assert_eq!(kinds("echo \"@@\" @@ \"@@\""), [Ok(DQ), Ok(WORD), Ok(DQ)]);
    }

    #[test]
    fn single_quotes() {
        assert_eq!(one("echo '@@'"), Ok(SQ));
        assert_eq!(one("echo 'a \"b @@ c\" d'"), Ok(SQ));
        assert_eq!(one("echo 'a \\' @@"), Ok(WORD), "a backslash does not escape in single quotes");
        assert_eq!(one("echo 'a $x `b` \\@@'"), Ok(SQ));
        assert_eq!(one("echo '$(' @@"), Ok(WORD));
    }

    #[test]
    fn comments() {
        assert_eq!(one("# note: @@"), Ok(Context::Comment));
        assert_eq!(one("echo a # note: @@\n"), Ok(Context::Comment));
        assert_eq!(one("echo a # note\necho @@"), Ok(WORD));
        assert_eq!(one("echo a;# @@"), Ok(Context::Comment));
        assert_eq!(one("#!/bin/sh\necho @@"), Ok(WORD));
        // Not comments.
        assert_eq!(kind(one("echo a#b @@")), Ok(WORD));
        assert_eq!(kind(one("echo $# @@")), Ok(WORD));
        assert_eq!(kind(one("echo ${#x} @@")), Ok(WORD));
        assert_eq!(one("echo '#' @@"), Ok(WORD));
        assert_eq!(one("echo \\# @@"), Ok(WORD));
        // A hole is never nothing when text follows it, so this `#` cannot
        // become the start of a comment.
        assert_eq!(kinds("echo @@# @@"), [Ok(WORD), Ok(WORD)]);
        assert_eq!(contexts("echo @@#x")[0], Ok(GLUED));
    }

    #[test]
    fn command_substitution_nests() {
        assert_eq!(one("x=$(echo @@)"), Ok(WORD));
        assert_eq!(one("echo \"$(echo @@)\""), Ok(WORD));
        assert_eq!(one("echo \"$(echo \"@@\")\""), Ok(DQ));
        assert_eq!(one("echo \"$(echo '@@')\""), Ok(SQ));
        assert_eq!(one("echo \"a $(echo \"b $(echo @@) c\") d\""), Ok(WORD));
        assert_eq!(one("echo \"a $(echo \"b $(echo c) @@\") d\""), Ok(DQ));
        assert_eq!(one("echo \"$(echo a) @@\""), Ok(DQ));
        assert_eq!(one("echo \"$(echo a)\" @@"), Ok(WORD));
        assert_eq!(one("echo $(echo a) @@"), Ok(WORD));
        // Quotes and escapes inside do not end it.
        assert_eq!(one("echo \"$(echo ')' @@)\""), Ok(WORD));
        assert_eq!(one("echo \"$(echo \")\" @@)\""), Ok(WORD));
        assert_eq!(one("echo \"$(echo \\) @@)\""), Ok(WORD));
        assert_eq!(one("echo \"$(echo \\) )\" @@"), Ok(WORD));
        // Subshells inside it are counted.
        assert_eq!(one("echo \"$( (cd /; pwd) ; echo @@)\""), Ok(WORD));
        assert_eq!(one("echo \"$( (cd /; pwd) ) @@\""), Ok(DQ));
        // Process substitution.
        assert_eq!(one("diff <(sort @@) b"), Ok(WORD));
        assert_eq!(one("diff <(sort a) @@"), Ok(WORD));
    }

    #[test]
    fn case_statements() {
        assert_eq!(kinds("case @@ in a) echo @@;; *) echo @@;; esac; echo @@"), [Ok(WORD); 4]);
        assert_eq!(one("case x in\n  a|b) echo @@ ;;\nesac"), Ok(WORD));
        assert_eq!(kind(one("case x in @@) echo hit;; esac")), Ok(WORD));
        // In a subshell the `)` of a pattern does not close the subshell.
        assert_eq!(one("(case x in a) echo \"@@\";; esac)"), Ok(DQ));
        assert_eq!(one("( (case x in a) echo one;; esac) ; echo \"@@\" )"), Ok(DQ));
        assert_eq!(kinds("(case x in a) echo;; esac; echo @@) ; echo \"@@\""), [Ok(WORD), Ok(DQ)]);
        // The balanced form is understood by every shell, also in `$(...)`.
        assert_eq!(one("echo \"$(case x in (a) echo @@;; esac)\""), Ok(WORD));
        assert_eq!(one("echo \"$(case x in (a) echo;; (*) echo;; esac) @@\""), Ok(DQ));
        assert_eq!(one("echo \"$(case x in (a) echo;; esac)\" @@"), Ok(WORD));
        // Nested.
        assert_eq!(one("(case x in a) case y in b) echo;; esac;; c) echo \"@@\";; esac)"), Ok(DQ));
        // Words that merely look like the keywords.
        assert_eq!(one("echo case in esac @@"), Ok(WORD));
        assert_eq!(one("(echo case x in a) ; echo \"@@\""), Ok(DQ));
        assert_eq!(one("(x=1 case; echo a) ; echo \"@@\""), Ok(DQ));
        assert_eq!(one("('case' x; echo) ; echo \"@@\""), Ok(DQ));
        // After a function header and after `function name` a command starts.
        assert_eq!(one("(f() case x in a) echo \"@@\";; esac)"), Ok(DQ));
        assert!(unclear(one("echo \"$(f() case x in a) echo;; esac) @@\"")), "the `case` is seen");
        assert!(unclear(one("echo \"$(f () { case x in a) echo;; esac; }) @@\"")));
        assert!(unclear(one("echo \"$(f () case x in a) echo;; esac) @@\"")));
        assert!(unclear(one("echo \"$(function f { case x in a) echo;; esac; }) @@\"")));
        assert_eq!(one("echo \"$(f() { case x in (a) echo;; esac; }) @@\""), Ok(DQ));
    }

    #[test]
    fn case_statements_that_are_not_followed() {
        // The unbalanced `)` inside `$(...)`: bash 3.2 ends the substitution
        // there, so what follows would be inside the double quotes for it
        // and inside the substitution for everyone else.
        assert!(unclear(one("echo \"$(case x in a) echo @@;; esac)\"")));
        assert!(unclear(one("echo \"$(case x in a) echo;; esac) @@\"")));
        assert!(unclear(one("echo \"$( (case x in a) echo one;; esac) ) @@\"")));
        // Holes before the doubtful place are unaffected.
        assert_eq!(kind(contexts("echo \"$(case @@ in a) echo;; esac)\"")[0]), Ok(WORD));
        // Malformed or unusual forms.
        assert!(unclear(one("(case x y in a) echo;; esac); echo @@")));
        assert!(unclear(one("(case x; in a) echo;; esac); echo @@")));
        assert!(unclear(one("(case x in a(b|c)) echo;; esac); echo @@")));
        assert!(unclear(one("(case x in (a)b) echo;; esac); echo @@")));
        assert!(unclear(one("(case x in a) echo;; ) ; echo @@")));
        assert!(unclear(one("(case x in ) echo;; esac) ; echo @@")));
    }

    #[test]
    fn refused_places() {
        assert_eq!(one("cat <<'EOF'\nhello @@\nEOF\n"), Err(Unsafe::QuotedHeredoc));
        assert_eq!(one("cat <<\"EOF\"\nhello @@\nEOF\n"), Err(Unsafe::QuotedHeredoc));
        assert_eq!(one("cat <<\\EOF\nhello @@\nEOF\n"), Err(Unsafe::QuotedHeredoc));
        assert_eq!(one("cat <<E'O'F\nhello @@\nEOF\n"), Err(Unsafe::QuotedHeredoc));
        assert_eq!(one("cat <<-'EOF'\n\thello @@\n\tEOF\n"), Err(Unsafe::QuotedHeredoc));
        assert_eq!(one("echo `echo @@`"), Err(Unsafe::Backquotes));
        assert_eq!(one("echo \"`echo @@`\""), Err(Unsafe::Backquotes));
        // In `${...}`, anywhere but in the word of a default.
        for script in [
            "echo ${x:@@}",
            "echo ${x:1:@@}",
            "echo \"${x:@@}\"",
            "echo ${x: -@@}",
            "echo ${x#@@}",
            "echo ${x%%@@}",
            "echo ${x/@@/y}",
            "echo ${x/y/@@}",
            "echo ${x^@@}",
            "echo ${#x@@}",
            "echo ${!x@@}",
            "echo ${x@@}",
            "echo ${@@}",
            "echo ${x[@@]}",
            "echo ${x[1]:-@@}",
            "echo ${x:#@@}",
            "echo ${x:|@@}",
            "echo ${x:-${y:@@}}",
            "echo ${x#\"@@\"}",
            "echo ${x#'@@'}",
            "echo ${*:-@@}",
            "echo ${#:-@@}",
        ] {
            assert_eq!(one(script), Err(Unsafe::ParameterExpansion), "{script}");
        }
        assert_eq!(one("echo $((1 + @@))"), Err(Unsafe::Arithmetic));
        assert_eq!(one("echo \"$((1 + @@))\""), Err(Unsafe::Arithmetic));
        assert_eq!(one("echo $(( \"@@\" + 1 ))"), Err(Unsafe::Arithmetic));
        assert_eq!(one("((i = @@))"), Err(Unsafe::Arithmetic));
        assert_eq!(one("for ((i = 0; i < @@; i++)); do :; done"), Err(Unsafe::Arithmetic));
        assert_eq!(one("echo $'a @@'"), Err(Unsafe::AnsiQuotes));
        assert_eq!(one("echo $'a \\@@'"), Err(Unsafe::AnsiQuotes));
        assert_eq!(one("echo \\@@"), Err(Unsafe::AfterBackslash));
        assert_eq!(one("echo \"\\@@\""), Err(Unsafe::AfterBackslash));
        assert_eq!(one("echo \"a\\\\\\@@\""), Err(Unsafe::AfterBackslash));
        assert_eq!(one("echo $@@"), Err(Unsafe::AfterDollar));
        assert_eq!(one("echo \"$@@\""), Err(Unsafe::AfterDollar));
        assert!(unclear(one("cat <<@@\nx\n")));
        assert!(unclear(one("echo $[1+@@]")));
    }

    #[test]
    fn the_word_of_a_default() {
        for operator in [":-", "-", ":=", "=", ":+", "+", ":?", "?"] {
            assert_eq!(one(&format!("echo \"${{x{operator}@@}}\"")), Ok(DQ), "{operator}");
            assert_eq!(one(&format!("echo \"${{x{operator}a @@ b}}\"")), Ok(DQ), "{operator}");
            assert_eq!(one(&format!("echo \"${{x{operator}\"@@\"}}\"")), Ok(DQ), "{operator}");
            assert_eq!(one(&format!("cat <<EOF\n${{x{operator}@@}}\nEOF")), Ok(DQ), "{operator}");
            assert_eq!(one(&format!("echo ${{x{operator}$(echo @@)}}")), Ok(WORD), "{operator}");
        }
        for operator in [":-", "-", ":+", "+", ":?", "?"] {
            assert_eq!(one(&format!("echo ${{x{operator}@@}}")), Ok(DEFAULT), "{operator}");
            assert_eq!(one(&format!("echo ${{x{operator}a@@b}}")), Ok(DEFAULT), "{operator}");
            assert_eq!(one(&format!("echo ${{x{operator}\"@@\"}}")), Ok(DQ), "{operator}");
            assert_eq!(one(&format!("echo ${{x{operator}'@@'}}")), Ok(SQ), "{operator}");
        }
        // What `${name:=word}` expands to is the variable, not the word:
        // outside double quotes it is split, whatever the word quoted.
        for operator in [":=", "="] {
            for script in [
                format!("echo ${{x{operator}@@}}"),
                format!(": ${{x{operator}a@@b}}"),
                format!("${{x{operator}@@}}"),
                format!("echo ${{x{operator}\"@@\"}}"),
                format!("echo ${{x{operator}'@@'}}"),
                format!("echo ${{y:-${{x{operator}@@}}}}"),
                format!("echo ${{x{operator}${{y:-@@}}}}"),
            ] {
                assert_eq!(one(&script), Err(Unsafe::UnquotedAssignment), "{script}");
            }
            assert_eq!(one(&format!("echo \"${{y:-${{x{operator}@@}}}}\"")), Ok(DQ), "{operator}");
        }
        assert_eq!(one("echo ${1:-@@}"), Ok(DEFAULT));
        assert_eq!(one("echo ${10-@@}"), Ok(DEFAULT));
        assert_eq!(one("echo ${_x1:-@@}"), Ok(DEFAULT));
        assert_eq!(one("echo \"${x:-${y:-@@}}\""), Ok(DQ));
        assert_eq!(one("echo ${x:-${y:-@@}}"), Ok(DEFAULT));
        assert_eq!(kinds("echo ${x:-@@} @@ \"${y:-@@}\" @@"), [Ok(WORD), Ok(WORD), Ok(DQ), Ok(WORD)]);
        // Whatever evaluates the expansion evaluates the word with it.
        assert_eq!(one("echo $(( ${x:-@@} ))"), Err(Unsafe::Arithmetic));
        assert_eq!(one("echo $(( \"${x:-@@}\" ))"), Err(Unsafe::Arithmetic));
        assert_eq!(one("arr[${x:-@@}]=1"), Err(Unsafe::Subscript));
        assert_eq!(one("echo ${x:${y:-@@}}"), Err(Unsafe::ParameterExpansion));
        assert_eq!(one("[[ ${x:-@@} -eq 1 ]]"), Err(Unsafe::ArithmeticTest));
        assert_eq!(one("[[ 1 -eq ${x:-@@} ]]"), Err(Unsafe::ArithmeticTest));
        assert_eq!(one("[[ 1 -eq \"${x:-@@}\" ]]"), Err(Unsafe::ArithmeticTest));
        assert_eq!(one("[[ 1 -eq $\"@@\" ]]"), Err(Unsafe::ArithmeticTest));
        assert_eq!(one("[[ -v ${x:-@@} ]]"), Err(Unsafe::NameTest));
        assert_eq!(kind(one("[[ 1 -eq $(echo ${x:-@@}) ]]")), Ok(WORD), "a command's output is its business");
        assert_eq!(one("ls *(${x:-@@})"), Err(Unsafe::PatternParentheses));
        assert_eq!(one("echo $'${x:-@@}'"), Err(Unsafe::AnsiQuotes));
        // Inside double quotes, shells do not agree on single quotes there.
        assert!(unclear(one("echo \"${x:-'@@'}\"")));
        assert!(unclear(one("echo ${x:-\\@@}")));
    }

    #[test]
    fn here_documents() {
        // With a plain delimiter, the body is read like double quotes,
        // except that a `"` means nothing there.
        assert_eq!(one("cat <<EOF\nhello @@\nEOF\n"), Ok(DQ));
        assert_eq!(one("cat <<-EOF\n\thello @@\n\tEOF\n"), Ok(DQ));
        assert_eq!(one("cat <<EOF\n@@\nEOF\n"), Ok(DQ));
        assert_eq!(one("cat <<EOF\n@@"), Ok(DQ), "ended by the end of the script");
        assert_eq!(kinds("cat <<EOF\n\"@@\" '@@' # @@\nEOF\n"), [Ok(DQ); 3]);
        assert_eq!(kinds("cat <<EOF\n\"\nEOF\necho @@ \"@@\""), [Ok(WORD), Ok(DQ)]);
        assert_eq!(kinds("cat <<EOF\n'\nEOF\necho @@ '@@'"), [Ok(WORD), Ok(SQ)]);
        assert_eq!(kinds("cat <<EOF\n$x@@ ${x}@@ $x:@@\nEOF\n"), [Ok(DQ); 3]);
        // A line with an interpolation is never the delimiter.
        assert_eq!(kinds("cat <<EOF\nEOF@@\n@@EOF\nEOF\necho @@"), [Ok(DQ), Ok(DQ), Ok(WORD)]);
        assert_eq!(kinds("cat <<EOF\nEOF \nEOFX\n @@\nEOF\necho @@"), [Ok(DQ), Ok(WORD)]);
        // What does not expand, or is evaluated, in double quotes is no
        // different here.
        assert_eq!(one("cat <<EOF\n\\@@\nEOF\n"), Err(Unsafe::AfterBackslash));
        assert_eq!(one("cat <<EOF\n\\\\@@\nEOF\n"), Ok(DQ));
        assert_eq!(one("cat <<EOF\n$@@\nEOF\n"), Err(Unsafe::AfterDollar));
        assert_eq!(one("cat <<EOF\n\\$@@\nEOF\n"), Ok(DQ));
        assert_eq!(one("cat <<EOF\n$#@@\nEOF\n"), Err(Unsafe::AfterParameter));
        assert_eq!(one("cat <<EOF\n$((1 + @@))\nEOF\n"), Err(Unsafe::Arithmetic));
        assert_eq!(one("cat <<EOF\n${x:@@}\nEOF\n"), Err(Unsafe::ParameterExpansion));
        assert_eq!(one("cat <<EOF\n`echo @@`\nEOF\n"), Err(Unsafe::Backquotes));
        assert_eq!(one("cat <<EOF\n$arr[@@]\nEOF\n"), Err(Unsafe::Subscript));
        assert_eq!(one("cat <<EOF\n$'@@'\nEOF\n"), Ok(DQ), "`$'` is nothing special there");
        // Expansions in the body nest as they do anywhere.
        assert_eq!(one("cat <<EOF\n${x:-@@}\nEOF\n"), Ok(DQ));
        assert_eq!(one("cat <<EOF\n${x:-\"@@\"}\nEOF\n"), Ok(DQ));
        assert_eq!(one("cat <<EOF\n$(echo @@)\nEOF\n"), Ok(WORD));
        assert_eq!(one("cat <<EOF\n$(echo \"@@\")\nEOF\n"), Ok(DQ));
        assert_eq!(one("cat <<EOF\n$(echo '@@')\nEOF\n"), Ok(SQ));
        assert_eq!(one("cat <<EOF\n$(echo a) @@\nEOF\n"), Ok(DQ));
        assert_eq!(kinds("cat <<EOF\n$(cat <<X\n@@\nX\n) @@\nEOF\necho @@"), [Ok(DQ), Ok(DQ), Ok(WORD)]);
        // Several on one line, of both kinds.
        assert_eq!(kinds("cat <<A <<B\na @@\nA\nb @@\nB\necho @@"), [Ok(DQ), Ok(DQ), Ok(WORD)]);
        assert_eq!(
            kinds("cat <<A <<'B' <<C\n@@\nA\n@@\nB\n@@\nC\necho @@"),
            [Ok(DQ), Err(Unsafe::QuotedHeredoc), Ok(DQ), Ok(WORD)]
        );
        // In a command substitution.
        assert_eq!(kinds("x=$(cat <<EOF\na @@\nEOF\n); echo @@"), [Ok(DQ), Ok(WORD)]);
        assert_eq!(kinds("x=\"$(cat <<EOF\na @@\nEOF\n) @@\""), [Ok(DQ), Ok(DQ)]);
        // The rest of the line that announces it is still a command.
        assert_eq!(kinds("cat <<EOF @@ \"@@\"\nbody @@\nEOF\n"), [Ok(WORD), Ok(DQ), Ok(DQ)]);
        assert_eq!(one("cat <<<@@"), Ok(WORD), "a here-string is a word");
        // An expansion left open at the end of the body: a syntax error
        // in every shell, and nothing after it is trusted.
        for script in [
            "cat <<EOF\n$(echo\nEOF\necho @@",
            "cat <<EOF\n${x:-\nEOF\necho @@",
            "cat <<EOF\n$((1 +\nEOF\necho @@",
            "cat <<EOF\n`echo\nEOF\necho @@",
            "cat <<EOF\n$(cat <<X\nEOF\nX\n)\necho @@",
        ] {
            assert!(unclear(one(script)), "{script}");
        }
        // A document inside `$(...)` with a parenthesis in it is not
        // followed, so documents do not nest more than two deep.
        let nested = |levels: usize| format!("{}@@", "cat <<EOF\n$(".repeat(levels));
        assert_eq!(one(&nested(1)), Ok(WORD));
        assert!(unclear(one(&nested(2))));
        assert!(unclear(one(&nested(MAX_HEREDOC_NESTING + 1))));
    }

    #[test]
    fn places_next_to_refused_ones_are_fine() {
        // An escaped backslash or dollar is just a character.
        assert_eq!(one("echo \\\\@@"), Ok(GLUED));
        assert_eq!(one("echo \"\\\\@@\""), Ok(DQ));
        assert_eq!(one("echo \\$@@"), Ok(GLUED));
        assert_eq!(one("echo \"\\$@@\""), Ok(DQ));
        assert_eq!(one("echo \"$$ @@\""), Ok(DQ));
        // zsh reads `$#name` as a length, and `$$'...'` as `$` and `$'...'`.
        // (`$@` is left out only because `@@` marks the holes in these tests.)
        for parameter in ["$$", "$#", "$?", "$!", "$*", "$-"] {
            assert_eq!(one(&format!("echo \"{parameter}@@\"")), Err(Unsafe::AfterParameter), "{parameter}");
            assert_eq!(one(&format!("echo {parameter}@@")), Err(Unsafe::AfterParameter), "{parameter}");
            assert_eq!(kind(one(&format!("echo {parameter} @@"))), Ok(WORD), "{parameter}");
        }
        assert_eq!(one("echo \"$HOME: @@\""), Ok(DQ));
        assert_eq!(one("echo \"$HOME:/@@\""), Ok(DQ));
        assert_eq!(one("echo \"${dir}@@\""), Ok(DQ));
        assert_eq!(one("echo \"$dir/@@\""), Ok(DQ));
        // The expansions end where they should.
        assert_eq!(one("echo ${x:-a} @@"), Ok(WORD));
        assert_eq!(one("echo \"${x:-\"a b\"} @@\""), Ok(DQ));
        assert_eq!(one("echo \"${x:-${y:-z}} @@\""), Ok(DQ));
        assert_eq!(one("echo \"${x:-$(echo @@)}\""), Ok(WORD));
        assert_eq!(one("echo $((1 + 2)) @@"), Ok(WORD));
        assert_eq!(one("echo \"$(( (1 + 2) * 3 )) @@\""), Ok(DQ));
        assert_eq!(one("echo $(( $(echo @@) + 1 ))"), Ok(WORD));
        assert_eq!(one("((i++)); echo @@"), Ok(WORD));
        assert_eq!(one("echo $'a\\nb' @@"), Ok(WORD));
        assert_eq!(one("echo `date` @@"), Ok(WORD));
        assert_eq!(one("echo \"`date` @@\""), Ok(DQ));
        assert_eq!(one("cat <<EOF\nhello\nEOF\necho @@"), Ok(WORD));
        assert_eq!(one("cat <<'EOF'\n\"unbalanced\nEOF\necho \"@@\""), Ok(DQ));
        assert_eq!(one("cat <<-EOF\n\thello\n\tEOF\necho @@"), Ok(WORD));
        assert_eq!(one("cat <<EOF @@\nbody\nEOF\n"), Ok(WORD), "the rest of the line is still a command");
    }

    #[test]
    fn giving_up() {
        // Each of these is something shells disagree about or that the
        // lexer does not model; everything after it is refused.
        let doubtful = [
            "echo `echo 'a'`; echo @@",
            "echo `echo \\`date\\``; echo @@",
            "echo `echo a # b`; echo @@",
            "echo `echo $(date)`; echo @@",
            "echo $'it\\'s'; echo @@",
            "echo \"${x:-'a'}\"; echo @@",
            "echo ${x:-\\}}; echo @@",
            "echo $((1 + 2) ); echo @@",
            "echo ${ echo a; }; echo @@",
            "echo ${| REPLY=a; }; echo @@",
            "ls (#i)readme; echo @@",
            "x=(a;b); echo @@",
            "x=(a | b)\necho @@",
            "x+=(a (b)); echo @@",
            "declare -a x=(a <b); echo @@",
            "echo $$\\\n@@",
            "echo $\\\n'x'; echo @@",
            "echo \"$\\\n(x)\"; echo @@",
            "cat <\\\n<EOF\nx\nEOF\necho @@",
            "echo $dir\\\nname; echo @@",
            "echo ${(s:}:)x}; echo @@",
            "(case x in a) echo ;| b) echo ;; esac); echo @@",
            "((echo a); echo b); echo @@",
            "echo $(( 'a' )); echo @@",
            "cat <<EOF\nline \\\nEOF\necho @@",
            "cat <<$X\nx\n$X\necho @@",
            "cat <<\"E$X\"\nx\nEOF\necho @@",
            "x=$(cat <<EOF\n(\nEOF\n); echo @@",
            "x=$(cat <<EOF); echo @@",
            "x=$(echo a # it's\n); echo @@",
            "cat <<EOF \"a\nb\"\nEOF\necho @@",
        ];
        for script in doubtful {
            assert!(unclear(one(script)), "{script}: {:?}", one(script));
        }
        // What came before the doubtful place keeps its answer.
        assert_eq!(kinds("echo @@ \"@@\"; echo `echo 'a'`; echo @@")[..2], [Ok(WORD), Ok(DQ)]);
    }

    #[test]
    fn array_subscripts() {
        // Shells evaluate a subscript as arithmetic, quotes or no quotes.
        assert_eq!(one("arr[@@]=x"), Err(Unsafe::Subscript));
        assert_eq!(one("arr[1+@@]=x"), Err(Unsafe::Subscript));
        assert_eq!(one("arr['@@']=x"), Err(Unsafe::Subscript));
        assert_eq!(one("arr[\"@@\"]=x"), Err(Unsafe::Subscript));
        assert!(one("arr[(@@)]=x").is_err());
        assert_eq!(one("arr[b[@@]]=x"), Err(Unsafe::Subscript));
        assert_eq!(one("echo $arr[@@]"), Err(Unsafe::Subscript), "a subscript in zsh");
        assert_eq!(one("echo \"$arr[@@]\""), Err(Unsafe::Subscript));
        assert_eq!(one("echo \"$arr[1,@@]\""), Err(Unsafe::Subscript));
        assert_eq!(one("echo file[@@]"), Err(Unsafe::Subscript), "indistinguishable from `file[...]=`");
        // A command inside the subscript is a command.
        assert_eq!(one("arr[$(echo @@)]=x"), Ok(WORD));
        // After the subscript, and where there is none.
        assert_eq!(kind(one("arr[1]=@@")), Ok(WORD));
        assert_eq!(kind(one("arr[b[1]]=@@")), Ok(WORD));
        assert_eq!(one("echo \"$arr[1] @@\""), Ok(DQ));
        assert_eq!(one("echo $arr[1 @@"), Ok(WORD), "a subscript ends with its word");
        assert_eq!(kind(one("echo [@@]")), Ok(WORD));
        assert_eq!(kind(one("echo *.[@@]")), Ok(WORD));
        assert_eq!(kind(one("[ @@ = x ]")), Ok(WORD));
        assert_eq!(kind(one("echo \"[@@]\"")), Ok(DQ));
        assert_eq!(kind(one("echo 1x[@@]")), Ok(WORD), "not a name");
    }

    #[test]
    fn arithmetic_tests() {
        // bash evaluates the operands of these as arithmetic expressions.
        for operator in ["-eq", "-ne", "-lt", "-le", "-gt", "-ge"] {
            assert_eq!(one(&format!("[[ @@ {operator} 1 ]]")), Err(Unsafe::ArithmeticTest), "{operator}");
            assert_eq!(one(&format!("[[ 1 {operator} @@ ]]")), Err(Unsafe::ArithmeticTest), "{operator}");
            assert_eq!(one(&format!("[[ x@@ {operator} 1 ]]")), Err(Unsafe::ArithmeticTest), "{operator}");
            assert_eq!(one(&format!("[[ @@x {operator} 1 ]]")), Err(Unsafe::ArithmeticTest), "{operator}");
            assert_eq!(one(&format!("[[ 1 {operator} x@@ ]]")), Err(Unsafe::ArithmeticTest), "{operator}");
            assert_eq!(one(&format!("[[ \"$x\" == a && @@   {operator} 1 ]]")), Err(Unsafe::ArithmeticTest));
            // `[` and `test` compare numbers without evaluating anything.
            assert_eq!(kind(one(&format!("[ @@ {operator} 1 ]"))), Ok(WORD), "{operator}");
            assert_eq!(kind(one(&format!("test 1 {operator} @@"))), Ok(WORD), "{operator}");
        }
        assert_eq!(one("[[ -v @@ ]]"), Err(Unsafe::NameTest));
        // Quotes do not keep the operand from being evaluated.
        assert_eq!(one("[[ \"@@\" -eq 1 ]]"), Err(Unsafe::ArithmeticTest));
        assert_eq!(one("[[ '@@' -eq 1 ]]"), Err(Unsafe::ArithmeticTest));
        assert_eq!(one("[[ 1 -lt \"@@\" ]]"), Err(Unsafe::ArithmeticTest));
        assert_eq!(one("[[ 1 -lt x'@@' ]]"), Err(Unsafe::ArithmeticTest));
        assert_eq!(one("[[ \"a @@ b\"x -ge 1 ]]"), Err(Unsafe::ArithmeticTest));
        assert_eq!(one("[[ -v \"@@\" ]]"), Err(Unsafe::NameTest));
        assert_eq!(kinds("[[ @@ == \"@@\" && \"@@\" -eq @@ ]]")[..2], [Ok(WORD), Ok(DQ)]);
        // Parentheses group tests there: they do not hide an operand.
        for script in [
            "[[ ( @@ -eq 1 ) ]]",
            "[[ (@@ -eq 1) || x == y ]]",
            "[[ ! ( 1 -lt @@ ) ]]",
            "[[ x == y || ( -t @@ ) ]]",
            "[[ ((@@ -ge 1)) ]]",
            "[[ ( \"@@\" -eq 1 ) ]]",
            "[[ x == y\n|| @@ -eq 1 ]]",
            "[[ ! @@ -eq 1 ]]",
        ] {
            assert_eq!(one(script), Err(Unsafe::ArithmeticTest), "{script}");
        }
        assert_eq!(kinds("[[ ( @@ == x ) && ( -n @@ ) ]] && echo \"@@\""), [Ok(WORD), Ok(WORD), Ok(DQ)]);
        assert_eq!(kinds("[[ $x == (a|@@) ]] && (echo @@)"), [Ok(WORD), Ok(WORD)]);
        // What a command in the operand prints is that command's business.
        assert_eq!(kind(one("[[ \"$(echo @@)\" -eq 1 ]]")), Ok(WORD));
        // String tests are fine.
        assert_eq!(kind(one("[[ @@ == x ]]")), Ok(WORD));
        assert_eq!(kind(one("[[ -n @@ ]]")), Ok(WORD));
        assert_eq!(kind(one("[[ -f @@ && 1 -eq 1 ]]")), Ok(WORD));
        assert_eq!(kind(one("[[ @@ =~ ^a ]]")), Ok(WORD));
        assert_eq!(kind(one("[[ 1 -eq 1 ]] && echo @@")), Ok(WORD));
        assert_eq!(kind(one("[[ 1 -eq 1 ]]; echo @@ -eq 1")), Ok(WORD));
    }

    #[test]
    fn words_that_the_shell_evaluates() {
        // What `-t` tests is a number to zsh.
        assert_eq!(one("[[ -t @@ ]]"), Err(Unsafe::ArithmeticTest));
        assert_eq!(one("[[ -t \"@@\" ]]"), Err(Unsafe::ArithmeticTest));
        assert_eq!(kind(one("[[ -f @@ ]]")), Ok(WORD));
        // The count of zsh's `repeat`.
        assert_eq!(one("repeat @@ echo hi"), Err(Unsafe::RepeatCount));
        assert_eq!(one("repeat \"@@\"; do echo hi; done"), Err(Unsafe::RepeatCount));
        assert_eq!(one("repeat x@@ echo"), Err(Unsafe::RepeatCount));
        assert_eq!(one("repeat ${n:-@@} echo"), Err(Unsafe::RepeatCount));
        assert_eq!(one("true && repeat @@ echo"), Err(Unsafe::RepeatCount));
        assert_eq!(kind(one("repeat 3 echo @@")), Ok(WORD));
        assert_eq!(kind(one("repeat $(echo @@) echo")), Ok(WORD));
        assert_eq!(one("repeat 3 case x in x) echo \"@@\";; esac"), Ok(DQ), "a command follows the count");
        assert_eq!(kind(one("echo repeat @@")), Ok(WORD));
        assert_eq!(kind(one("repeat; @@")), Ok(WORD));
        // The arguments of `let`.
        assert_eq!(one("let @@"), Err(Unsafe::Arithmetic));
        assert_eq!(one("let n=@@"), Err(Unsafe::Arithmetic));
        assert_eq!(one("let \"n = @@ + 1\" m=2"), Err(Unsafe::Arithmetic));
        assert_eq!(one("let n=1 'm = @@'"), Err(Unsafe::Arithmetic));
        assert_eq!(kind(one("let n=1; echo @@")), Ok(WORD));
        assert_eq!(kind(one("let n=1; @@")), Ok(WORD));
        assert_eq!(kind(one("let n=1\n@@ x")), Ok(WORD));
        assert_eq!(kind(one("echo let @@")), Ok(WORD));
        // An assignment to a variable that is kept as a number.
        for name in ["RANDOM", "OPTIND", "HISTCMD", "COLUMNS", "LINES", "SECONDS", "HISTSIZE", "SHLVL"] {
            for script in [
                format!("{name}=@@"),
                format!("{name}=@@ command"),
                format!("{name}=\"@@\""),
                format!("{name}='@@'"),
                format!("{name}=x@@"),
                format!("{name}+=@@"),
                format!("{name}=${{x:-@@}}"),
                format!("{name}=$\"@@\""),
                format!("A=1 {name}=@@ command"),
                format!("export {name}=@@"),
                format!("local {name}=@@"),
                format!("readonly A=1 {name}=@@"),
                format!("true; {name}=@@"),
                format!("if {name}=@@; then :; fi"),
            ] {
                assert_eq!(one(&script), Err(Unsafe::IntegerVariable), "{script}");
            }
            // What a command substitution prints is that command's business,
            // and so is what another command makes of its arguments.
            for script in [
                format!("{name}=$(echo @@)"),
                format!("env {name}=@@ command"),
                format!("echo {name}=@@"),
                format!("A=1 env {name}=@@"),
                format!("x{name}=@@"),
                format!("{name}x=@@"),
                format!("{name}=1 @@"),
                format!("echo ${name} @@"),
            ] {
                assert_eq!(kind(one(&script)), Ok(WORD), "{script}");
            }
        }
        // A variable declared as a number, or as a reference to another.
        for script in [
            "declare -i n=@@",
            "typeset -i n=@@",
            "local -i n=@@",
            "declare -ri n=@@",
            "declare -i a=1 b=@@",
            "declare -i n=\"@@\"",
            "declare -i n=x@@",
            "typeset -F f=@@",
            "typeset -E f=@@",
            "integer n=@@",
            "float f=@@",
            "f() { local -i n=@@; }",
            "f () { local -i n=@@; }",
            "function f { local -i n=@@; }",
            "f() { RANDOM=@@; }",
            "f() RANDOM=@@",
            "f() { { OPTIND=@@; }; }",
        ] {
            assert_eq!(one(script), Err(Unsafe::IntegerVariable), "{script}");
        }
        for script in [
            "declare n=@@",
            "declare -r n=@@",
            "declare -x n=@@",
            "local n=@@",
            "export n=@@",
            "declare -a arr=(@@)",
            "declare -i n; echo @@",
            "declare -i n; m=@@",
            "declare -i n\nm=@@",
            "echo -i n=@@",
            "width=1 declare limit=@@",
        ] {
            assert_eq!(kind(one(script)), Ok(WORD), "{script}");
        }
        // A redirection does not make what follows it an argument: the
        // assignment after it is still an assignment.
        for script in [
            ">out RANDOM=@@",
            "2>&1 RANDOM=@@",
            "<in >out RANDOM=@@ command",
            "A=1 >out RANDOM=@@",
            "2>/dev/null OPTIND=@@",
            ">>log RANDOM=@@",
            "<<<x RANDOM=@@",
            ">out declare -i n=@@",
            "A=1 2>&1 local -i n=@@",
        ] {
            assert_eq!(one(script), Err(Unsafe::IntegerVariable), "{script}");
        }
        assert_eq!(one(">out let @@"), Err(Unsafe::Arithmetic));
        assert_eq!(one("A=1 let @@"), Err(Unsafe::Arithmetic));
        for script in
            ["command >out RANDOM=@@", "echo 2>&1 RANDOM=@@", ">out command RANDOM=@@", "echo 2>out @@", "2>out @@"]
        {
            assert_eq!(kind(one(script)), Ok(WORD), "{script}");
        }
        // The name of a variable, for a command that takes names: zsh
        // evaluates a subscript in it.
        for script in [
            "export @@",
            "export \"@@\"",
            "export @@=1",
            "export x@@=1",
            "export A=1 @@",
            "declare @@",
            "declare --@@",
            "typeset -g @@",
            "local @@",
            "readonly @@",
            "integer @@",
            "unset @@",
            "unset -v \"@@\"",
            "unset a @@",
            "unset a=@@",
            "A=1 export @@",
            ">out unset @@",
            "declare -n ref=@@",
            "local -rn ref=\"@@\"",
        ] {
            assert_eq!(one(script), Err(Unsafe::VariableName), "{script}");
        }
        for script in
            ["echo export @@", "export A=@@", "export A=1; echo @@", "unset a; @@", "exported @@", "x=unset @@"]
        {
            assert_eq!(kind(one(script)), Ok(WORD), "{script}");
        }
        // The keys of an array assignment are subscripts.
        for script in [
            "arr=([@@]=v)",
            "arr=([\"@@\"]=v)",
            "arr=(['@@']=v)",
            "arr=(a [@@]=v)",
            "arr=([x@@]=v)",
            "arr+=([@@]=v)",
            "declare -a arr=([@@]=v)",
            "arr=([1]=a\n  [@@]=b)",
            "arr=([${k:-@@}]=v)",
        ] {
            assert_eq!(one(script), Err(Unsafe::Subscript), "{script}");
        }
        for script in ["arr=([1]=@@)", "arr=([1]=a @@)", "arr=(@@)", "arr=(x @@ [1]=y)", "arr=([$(echo @@)]=v)"] {
            assert_eq!(kind(one(script)), Ok(WORD), "{script}");
        }
    }

    #[test]
    fn descriptor_targets() {
        // The target of `>&` and `<&`, however it is written: bash before
        // 5.3 expands the target of `>&` again when it is not a number.
        for script in [
            "echo hi >&@@",
            "echo hi 1>&@@",
            "echo hi 2>&@@",
            "echo hi >& @@",
            "echo hi >&\t@@",
            "echo hi >&\\\n@@",
            "echo hi >&@@ 2>&1",
            "echo hi >&@@-",
            "echo hi >&x@@",
            "echo hi >&@@x",
            "echo hi >&\"@@\"",
            "echo hi >&\"x@@\"",
            "echo hi >&'@@'",
            "echo hi >&$\"@@\"",
            "echo hi >&${u:-@@}",
            "echo hi >&\"${u:-@@}\"",
            "echo hi >&${u:-\"@@\"}",
            "echo hi >&$(echo @@)",
            "echo hi >&$(echo \"@@\")",
            "echo hi >&\"$(echo '@@')\"",
            "echo hi >&$(echo $(echo @@))",
            "echo hi >&$(cat <@@)",
            "echo hi >&$(cat <<EOF\n@@\nEOF\n)",
            "echo hi >&$x@@",
            "cat <&@@",
            "cat 0<&@@",
            "cat <& @@",
            "cat <&\"@@\"",
            "cat <&@@-",
            "exec 3>&@@",
            "exec {fd}>&@@",
            "{ echo hi; } >&@@",
            "(echo hi) >&@@",
            ">&@@ echo hi",
            "echo hi | cat >&@@",
            "echo hi >&2 >&@@",
            "echo hi >&2>&@@",
            "x=$(echo hi >&@@)",
            "echo \"$(echo hi >&@@)\"",
            "[[ -n x ]] >&@@",
        ] {
            assert_eq!(one(script), Err(Unsafe::DescriptorTarget), "{script}");
        }
        assert_eq!(kinds("echo hi >&@@@@"), [Err(Unsafe::DescriptorTarget); 2]);
        assert_eq!(
            kinds("echo hi >&$(echo @@ \"@@\") @@"),
            [Err(Unsafe::DescriptorTarget), Err(Unsafe::DescriptorTarget), Ok(WORD)]
        );
        // Other reasons come first.
        assert_eq!(one("echo hi >&\\@@"), Err(Unsafe::AfterBackslash));
        assert_eq!(one("echo hi >&$@@"), Err(Unsafe::AfterDollar));
        assert_eq!(one("echo hi >&`echo @@`"), Err(Unsafe::Backquotes));
        assert_eq!(one("echo hi >&$((@@))"), Err(Unsafe::Arithmetic));
        assert_eq!(one("echo hi >&${x:@@}"), Err(Unsafe::ParameterExpansion));
        // The target is one word, and the other redirections expand
        // theirs once: any value may go there.
        for script in [
            "echo hi >&2 @@",
            "echo hi 2>&1 @@",
            "echo hi >&2; echo @@",
            "echo hi >&2\necho @@",
            "echo hi >&2 | cat @@",
            "echo hi >&2 && echo @@",
            "echo hi >&- @@",
            "echo hi >&$fd @@",
            "echo hi >&\"$fd\" @@",
            "echo hi >&$(tty) @@",
            // (The target is the name of a pipe, not what is written to it.)
            "echo hi >&<(echo @@)",
            "echo hi >& >(cat @@)",
            "(echo hi >&2) @@",
            "echo hi >&2 >@@",
            "echo hi >&2>@@",
            "echo hi >&2 <@@",
            "echo hi >@@",
            "echo hi > @@",
            "echo hi >>@@",
            "echo hi >|@@",
            "echo hi 2>@@",
            "echo hi &>@@",
            "echo hi &>>@@",
            "echo hi >@@ 2>&1",
            "echo hi 2>&1 >@@",
            "cat <@@",
            "cat <>@@",
            "cat <<<@@",
            "echo hi {fd}>@@",
            "echo hi |& cat @@",
            "echo hi & echo @@",
            "echo hi > &@@",
        ] {
            assert_eq!(kind(one(script)), Ok(WORD), "{script}");
        }
        assert_eq!(one("echo hi >\"@@\" 2>&1"), Ok(DQ));
        assert_eq!(one("cat >&2 <<EOF\n@@\nEOF"), Ok(DQ));
        assert_eq!(one("cat >&2<<EOF\n@@\nEOF"), Ok(DQ));
        assert_eq!(one("cat >&$fd<<EOF\n@@\nEOF"), Ok(DQ));

        // An integer may be the whole target, unquoted: `"${name}"`.
        for script in [
            "echo hi >&@@",
            "echo hi 2>&@@",
            "echo hi >& @@",
            "echo hi >&\\\n@@",
            "echo hi >&@@ 2>&1",
            "echo hi >&@@;",
            "echo hi >&@@>out",
            "(echo hi >&@@)",
            "cat <&@@",
            "exec 3>&@@",
            "exec 3<&@@\n",
            "x=$(echo hi >&@@)",
            "echo hi >&$(echo x >&@@)",
        ] {
            assert_eq!(one(script), Err(Unsafe::DescriptorTarget), "{script}");
            assert_eq!(number(script), Some(Number::Word), "{script}");
        }
        for script in [
            "echo hi >&@@-",
            "echo hi >&x@@",
            "echo hi >&1@@",
            "echo hi >&@@0",
            "echo hi >&\"@@\"",
            "echo hi >&'@@'",
            "echo hi >&\"\"@@",
            "echo hi >&${u:-@@}",
            "echo hi >&$(echo @@)",
            "echo hi >&$(cat <@@)",
            "echo hi >&$x@@",
            "echo hi >&@@$x",
            "cat <&@@-",
        ] {
            assert_eq!(one(script), Err(Unsafe::DescriptorTarget), "{script}");
            assert_eq!(number(script), None, "{script}");
        }
        assert!(examine_all("echo hi >&@@@@").iter().all(|hole| hole.number.is_none()));
    }

    /// A number that is the target of one redirection and stands directly
    /// before the next is not waited for any longer: the word after the
    /// here-document is the command.
    #[test]
    fn a_target_directly_before_another_redirection() {
        assert_eq!(one("cat >&2<<EOF\nx\nEOF\nlet @@"), Err(Unsafe::Arithmetic));
        assert_eq!(one("cat >&2<<EOF\nx\nEOF\nRANDOM=@@"), Err(Unsafe::IntegerVariable));
        assert_eq!(one("cat <&3<<EOF\nx\nEOF\nunset @@"), Err(Unsafe::VariableName));
        assert_eq!(one("cat >&2<<EOF\nx\nEOF\nrepeat @@ echo"), Err(Unsafe::RepeatCount));
        assert_eq!(one("cat >&2 <<EOF\nx\nEOF\nlet @@"), Err(Unsafe::Arithmetic));
    }

    /// How an integer may be written in the one hole of `script`, which
    /// is refused as a place that is evaluated; `None` when it may not.
    fn number(script: &str) -> Option<Number> {
        let mut pieces = Vec::new();
        for (index, text) in script.split("@@").enumerate() {
            if index > 0 {
                pieces.push(Piece::Hole);
            }
            pieces.push(Piece::Text(text));
        }
        let holes = examine(&pieces);
        assert_eq!(holes.len(), 1, "{script}");
        assert!(holes[0].place.is_err() || holes[0].number.is_none(), "{script}: a number where any value may go");
        holes[0].number
    }

    #[test]
    fn where_an_integer_may_stand() {
        // In an arithmetic expression, as an operand of its own: the name
        // of the variable is written.
        for script in [
            "echo $((@@))",
            "echo $(( @@ + 1 ))",
            "echo $((5-@@))",
            "echo $(( 2*@@ ))",
            "echo $(( (@@) ))",
            "echo $((1 - -@@))",
            "echo $((@@ - -1))",
            "echo $((@@==1)) $((@@<=1))",
            "echo \"$(( @@ ))\"",
            "echo $(( \"@@\" ))",
            "echo $(( ${x:-@@} ))",
            "echo $((arr[@@]))",
            "x=$((@@))",
            "((v = @@))",
            "((v += @@))",
            "!((@@))",
            "for ((i=@@; i<5; i++)); do :; done",
            "cat <<EOF\n$(( @@ ))\nEOF",
            "let v=@@+1",
            "let @@",
            "let \"v = @@ + 1\"",
            "let 'v = @@'",
            "let \"v=@@\"",
            "let 'v='@@",
            "let v=\"@@\"+1",
            "echo $(( 1 + \"@@\" ))",
        ] {
            for hole in examine_all(script) {
                assert_eq!(hole.place, Err(Unsafe::Arithmetic), "{script}");
                assert_eq!(hole.number, Some(Number::Name), "{script}");
            }
        }
        // Not where the name would run into what stands next to it, or
        // would be something to assign to.
        for script in [
            "echo $((x@@))",
            "echo $((@@0))",
            "echo $((2@@))",
            "echo $((16#@@))",
            "echo $((@@x))",
            "echo $((@@[1]))",
            "echo $((@@(1)))",
            "echo $((@@++))",
            "echo $((@@ --))",
            "echo $((++@@))",
            "echo $((-- @@))",
            "echo $((5--@@))",
            "echo $((@@ = 5))",
            "echo $((@@+=1))",
            "echo $((@@ <<= 1))",
            "echo $((@@**=2))",
            "echo $(( \"@@\"5 ))",
            "echo $(( 5\"@@\" ))",
            "echo $(( \"@@\"++ ))",
            "echo $(( \"@@\"\"1\" ))",
            "echo $(( ${x}@@ ))",
            "echo $(( @@$x ))",
            "echo $(( @@`echo 1` ))",
            "let \"v = x@@\"",
            "let v'@@'=1",
            "((@@|=1))",
            "let @@=1",
        ] {
            assert_eq!(one(script), Err(Unsafe::Arithmetic), "{script}");
            assert_eq!(number(script), None, "{script}");
        }
        assert_eq!(kinds("echo $((@@@@))"), [Err(Unsafe::Arithmetic); 2]);
        assert!(examine_all("echo $((@@@@))").iter().all(|hole| hole.number.is_none()));
        assert_eq!(one("echo $((\\@@))"), Err(Unsafe::AfterBackslash));
        assert_eq!(number("echo $((\\@@))"), None);
        assert_eq!(number("echo $(($@@))"), None);

        // As the whole of a subscript: `${name}`.
        for script in [
            "arr[@@]=x",
            "echo $arr[@@]",
            "echo \"$arr[@@]\"",
            "arr=([@@]=v)",
            "arr=(a [@@]=v)",
            "arr[b[@@]]=x",
            "echo file[@@]",
        ] {
            assert_eq!(one(script), Err(Unsafe::Subscript), "{script}");
            assert_eq!(number(script), Some(Number::Reference), "{script}");
        }
        for script in ["arr[1+@@]=x", "arr[@@+1]=x", "arr[\"@@\"]=x", "arr['@@']=x", "arr[${k:-@@}]=x", "arr=([x@@]=v)"]
        {
            assert_eq!(one(script), Err(Unsafe::Subscript), "{script}");
            assert_eq!(number(script), None, "{script}");
        }

        // As a word of its own where a command takes a number: `"${name}"`.
        for (script, reason) in [
            ("[[ @@ -eq 1 ]]", Unsafe::ArithmeticTest),
            ("[[ 1 -lt @@ ]]", Unsafe::ArithmeticTest),
            ("[[ $x == a && @@ -ge 0 ]]", Unsafe::ArithmeticTest),
            ("[[ -t @@ ]]", Unsafe::ArithmeticTest),
            ("[[ ( @@ -eq 1 ) ]]", Unsafe::ArithmeticTest),
            ("[[ (@@ -eq 1) || ! (2 -lt 3) ]]", Unsafe::ArithmeticTest),
            ("[[ x == y || ! (2 -lt @@) ]]", Unsafe::ArithmeticTest),
            ("repeat @@ echo hi", Unsafe::RepeatCount),
            ("repeat @@; do echo hi; done", Unsafe::RepeatCount),
            ("RANDOM=@@", Unsafe::IntegerVariable),
            ("COLUMNS=@@ ls", Unsafe::IntegerVariable),
            ("OPTIND=@@;", Unsafe::IntegerVariable),
            ("(RANDOM=@@)", Unsafe::IntegerVariable),
            ("export LINES=@@", Unsafe::IntegerVariable),
            ("declare -i n=@@", Unsafe::IntegerVariable),
            ("local -i a=1 b=@@", Unsafe::IntegerVariable),
            ("integer n=@@", Unsafe::IntegerVariable),
            ("typeset -F f=@@", Unsafe::IntegerVariable),
        ] {
            assert_eq!(one(script), Err(reason), "{script}");
            assert_eq!(number(script), Some(Number::Word), "{script}");
        }
        for script in [
            "[[ \"@@\" -eq 1 ]]",
            "[[ x@@ -eq 1 ]]",
            "[[ 1 -eq '@@' ]]",
            "[[ 1 -eq @@x ]]",
            "[[ 1 -eq ${x:-@@} ]]",
            "repeat x@@ echo",
            "repeat \"@@\" echo",
            "RANDOM=@@1",
            "RANDOM=1@@",
            "RANDOM=\"@@\"",
            "RANDOM=${x:-@@}",
            "declare -i n=@@+1",
        ] {
            assert!(one(script).is_err(), "{script}");
            assert_eq!(number(script), None, "{script}");
        }

        // Never where the place is not about a number, or takes any value.
        for script in [
            "[[ -v @@ ]]",
            "declare -n ref=@@",
            "export @@",
            "unset @@",
            "echo ${x:@@}",
            "echo ${x:1:@@}",
            "ls *(@@)",
            ": ${y:=@@}",
            "echo $'@@'",
            "cat <<'EOF'\n@@\nEOF",
            "echo `expr @@`",
            "echo $[@@]",
            "echo @@",
            "echo \"@@\"",
            "x=@@",
            "[ @@ -eq 1 ]",
        ] {
            assert_eq!(number(script), None, "{script}");
        }
    }

    /// Everything about every hole of a script written with `@@`.
    fn examine_all(script: &str) -> Vec<Hole> {
        let mut pieces = Vec::new();
        for (index, text) in script.split("@@").enumerate() {
            if index > 0 {
                pieces.push(Piece::Hole);
            }
            pieces.push(Piece::Text(text));
        }
        examine(&pieces)
    }

    #[test]
    fn words_with_parentheses() {
        // Parentheses that belong to a word are a glob pattern (in zsh,
        // `e:command:` there is a qualifier that runs the command), read by
        // rules of the shell's own.
        assert_eq!(one("ls *(@@)"), Err(Unsafe::PatternParentheses));
        assert_eq!(one("ls !(a|@@)"), Err(Unsafe::PatternParentheses));
        assert_eq!(one("ls *(\"@@\")"), Err(Unsafe::PatternParentheses));
        assert_eq!(one("ls *('@@')"), Err(Unsafe::PatternParentheses));
        assert_eq!(kind(one("ls *($(echo @@))")), Ok(WORD));
        assert_eq!(one("ls *(.) @@"), Ok(WORD));
        assert!(unclear(one("ls *(a\n#b) @@")));
        assert!(unclear(one("ls !(a #b) @@")));
        // An array is a list of words.
        assert_eq!(one("arr=(@@)"), Ok(WORD));
        assert_eq!(one("arr=(a # note\n  @@)"), Ok(WORD));
        assert_eq!(one("(echo @@)"), Ok(WORD));
        // `((` is arithmetic wherever it stands: bash reads `!((...))` as a
        // negated arithmetic command.
        assert_eq!(one("!((@@))"), Err(Unsafe::Arithmetic));
        assert_eq!(one("! ((@@))"), Err(Unsafe::Arithmetic));
        assert_eq!(one("x((@@))"), Err(Unsafe::Arithmetic));
        // A negated subshell keeps track of `case`.
        assert_eq!(one("!(case x in a) echo;; esac) ; echo \"@@\""), Ok(DQ));
        // zsh reads `$$'...'` as `$` and a `$'...'` string.
        assert!(unclear(one("echo $$'x' @@")));
        assert!(unclear(one("echo $$\"x\" @@")));
        assert!(unclear(one("echo $$(x) @@")));
        assert_eq!(kind(one("echo $$ 'x' @@")), Ok(WORD));
        assert_eq!(kind(one("echo $$.txt @@")), Ok(WORD));
        // Function definitions, arrays and globs: balanced, part of a word.
        assert_eq!(one("f() { echo \"@@\"; }"), Ok(DQ));
        assert_eq!(one("f () { echo \"@@\"; }"), Ok(DQ));
        assert_eq!(kind(one("arr=(a \"b\" @@)")), Ok(WORD));
        assert_eq!(kind(one("arr=(a b); x=${arr[0]} y=@@")), Ok(WORD));
        assert_eq!(kind(one("arr=(a \"b;c\" 'd|e' $(f; g) \\;); echo @@")), Ok(WORD));
        assert_eq!(one("arr=(a b); echo \"@@\""), Ok(DQ));
        assert_eq!(one("ls !(*.txt|*.md) \"@@\""), Ok(DQ));
        assert_eq!(one("ls *(.) \"@@\""), Ok(DQ));
        assert_eq!(one("[[ $x == (a|b) ]] && echo \"@@\""), Ok(DQ));
        // A stray `)` closes nothing.
        assert_eq!(one("echo a) \"@@\""), Ok(DQ));
    }

    #[test]
    fn line_continuations() {
        assert_eq!(one("echo a \\\n  @@"), Ok(WORD));
        // `$` and what follows the continuation would be read together.
        assert!(unclear(one("echo $\\\n@@")));
        assert!(unclear(one("echo \"$\\\n@@\"")));
        // Ordinary continuations after operators are fine.
        assert_eq!(one("true &&\\\n  echo @@"), Ok(WORD));
        assert_eq!(one("true |\\\n  cat @@"), Ok(WORD));
        assert_eq!(one("echo $dir \\\n  @@"), Ok(WORD));
        // The words on either side of a continuation are one word.
        assert_eq!(one("echo pre\\\n@@"), Ok(GLUED));
        assert_eq!(kind(one("echo a\\\n#b @@")), Ok(WORD), "`a#b` is not a comment");
        assert_eq!(one("echo \"a \\\n  @@\""), Ok(DQ));
        assert_eq!(one("echo a \\\n# @@"), Ok(Context::Comment));
    }

    #[test]
    fn never_panics_and_stays_linear() {
        // Every pair of interesting characters around a hole, and
        // unterminated everything.
        let alphabet =
            ['\'', '"', '\\', '$', '`', '(', ')', '{', '}', '<', '>', '#', '\n', ' ', ';', '|', '&', 'a', '='];
        for a in alphabet {
            for b in alphabet {
                for c in alphabet {
                    let script = format!("{a}{b}@@{c}{a}@@{b}");
                    assert_eq!(contexts(&script).len(), 2, "{script:?}");
                }
            }
        }
        for prefix in ["", "$(", "\"", "'", "${", "$((", "`", "cat <<EOF\n", "case x in ", "$'", "(", "(("] {
            let script = format!("{prefix}@@");
            assert_eq!(contexts(&script).len(), 1);
        }
        assert!(contexts("").is_empty());
        assert_eq!(classify(&[Piece::Hole]), [Ok(WORD)]);
        assert_eq!(classify(&[Piece::Text("echo $@"), Piece::Hole]), [Err(Unsafe::AfterParameter)]);

        // Random scripts made of everything the lexer looks at.
        let tokens = [
            "'", "\"", "\\", "$", "$(", ")", "(", "${", "}", "{", "`", "#", "\n", " ", ";", ";;", "|", "&", "<", ">",
            "<<", "<<-", "<<<", "EOF", "case", "in", "esac", "$((", "((", "))", "$'", "$\"", "=", "+=", "x", "a b",
            "$x", "$1", "$$", "$#", "[[", "]]", "if", "then", "fi", "function", "f()", "@@", "@@", "@@", "\t", "-",
            "*",
        ];
        let mut state = 0x2545f4914f6cdd1du64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..20_000 {
            let length = (next() % 24) as usize;
            let script: String = (0..length).map(|_| tokens[(next() % tokens.len() as u64) as usize]).collect();
            let holes = script.matches("@@").count();
            assert_eq!(contexts(&script).len(), holes, "{script:?}");
            // The answer for a hole depends only on what stands before it
            // and at most two characters after it (but for an operand of an
            // arithmetic test, which is recognised by the operator after it,
            // and for a here-document, whose end is found first).
            if let Some(at) = script.find("@@") {
                let cut = script[at + 2..].char_indices().nth(2).map_or(script.len(), |(index, _)| at + 2 + index);
                let prefix = &script[..cut];
                if !prefix[at + 2..].contains("@@")
                    && !script[..at].contains("<<")
                    && contexts(&script)[0] != Err(Unsafe::ArithmeticTest)
                {
                    assert_eq!(contexts(prefix)[0], contexts(&script)[0], "{script:?}");
                }
            }
        }

        // Deep nesting and long input, well within a second.
        let started = std::time::Instant::now();
        let deep = format!("{}@@{}", "\"$(echo ".repeat(50_000), ")\"".repeat(50_000));
        assert_eq!(one(&deep), Ok(WORD));
        let wide = "echo \"a $(echo 'b') c\" # comment\ncat <<EOF\nline\nEOF\n".repeat(20_000) + "echo @@";
        assert_eq!(one(&wide), Ok(WORD));
        let cases = "(case x in a) echo;; esac)\n".repeat(20_000) + "echo \"@@\"";
        assert_eq!(one(&cases), Ok(DQ));
        let params = format!("echo {}@@", "\"${x:-".repeat(50_000));
        assert_eq!(one(&params), Ok(DQ));
        let offsets = format!("echo {}@@", "\"${x:".repeat(50_000));
        assert_eq!(one(&offsets), Err(Unsafe::ParameterExpansion));
        let documents = "cat <<EOF\nline @@ $(echo \"@@\") ${x:-@@}\nEOF\n".repeat(20_000);
        assert_eq!(contexts(&documents).len(), 60_000);
        assert!(contexts(&documents).iter().all(|result| result.is_ok()));
        let unended = "cat <<EOF\n$(cat <<A <<B\n@@\n".repeat(20_000);
        assert_eq!(contexts(&unended).len(), 20_000);
        let holes = "echo \"@@\" @@ '@@'\n".repeat(20_000);
        assert_eq!(contexts(&holes).len(), 60_000);
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "{:?}", started.elapsed());
    }
}
