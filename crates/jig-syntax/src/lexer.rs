//! The token-level lexer.
//!
//! Lexing is a pure function of a position: [`lex`] skips trivia and returns
//! the token that starts there, without recording anything. The parser calls
//! it on demand, which lets it switch freely between token mode and the raw
//! text of strings, backticks and recipe bodies. Lexical errors are returned
//! as [`Kind::Error`] tokens and only become diagnostics when the parser
//! trips over them.
//!
//! Strings and backticks are not tokens: the lexer returns only their opening
//! quote and the parser scans the rest, because they contain interpolated
//! expressions.

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Kind {
    Ident,
    Int(i64),
    Float(f64),
    /// The opening `"` of an interpolated string.
    DQuote,
    /// The opening `'` of a raw string.
    SQuote,
    /// The opening `` ` `` of a command.
    Backtick,
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Comma,
    Colon,
    ColonEq,
    ColonColon,
    Eq,
    EqEq,
    BangEq,
    Bang,
    OrOr,
    Pipe,
    AndAnd,
    Plus,
    Slash,
    DashDash,
    Dash,
    DotDot,
    Newline,
    Eof,
    Error(LexError),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum LexError {
    /// A character that starts no token.
    Char(char),
    /// Digits run straight into letters, as in `1e5` or `3d`.
    BadNumber,
    IntRange,
    FloatRange,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Token {
    pub kind: Kind,
    pub start: usize,
    pub end: usize,
}

pub(crate) fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

pub(crate) fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

/// Lexes the token that follows `from`, never reading at or past `limit`.
///
/// Whitespace and `#` comments are skipped. Line ends are skipped too unless
/// `newlines` is set, in which case they are returned as [`Kind::Newline`].
pub(crate) fn lex(src: &str, from: usize, limit: usize, newlines: bool) -> Token {
    let b = src.as_bytes();
    let limit = limit.min(b.len());
    let mut p = from;
    while p < limit {
        match b[p] {
            b' ' | b'\t' => p += 1,
            b'\r' => {
                if newlines && p + 1 < limit && b[p + 1] == b'\n' {
                    break;
                }
                p += 1;
            }
            b'\n' => {
                if newlines {
                    break;
                }
                p += 1;
            }
            b'#' => {
                while p < limit && b[p] != b'\n' {
                    p += 1;
                }
            }
            _ => break,
        }
    }
    if p >= limit {
        return Token { kind: Kind::Eof, start: limit, end: limit };
    }

    let start = p;
    let next = if p + 1 < limit { b[p + 1] } else { 0 };
    let (kind, len) = match b[p] {
        b'\n' => (Kind::Newline, 1),
        b'\r' => (Kind::Newline, 2),
        c if is_ident_start(c) => {
            let mut e = p + 1;
            while e < limit && is_ident_continue(b[e]) {
                e += 1;
            }
            (Kind::Ident, e - p)
        }
        c if c.is_ascii_digit() => number(src, p, limit),
        b'-' if next == b'-' => (Kind::DashDash, 2),
        b'-' if next.is_ascii_digit() => number(src, p, limit),
        b'-' => (Kind::Dash, 1),
        b'"' => (Kind::DQuote, 1),
        b'\'' => (Kind::SQuote, 1),
        b'`' => (Kind::Backtick, 1),
        b'(' => (Kind::LParen, 1),
        b')' => (Kind::RParen, 1),
        b'[' => (Kind::LBracket, 1),
        b']' => (Kind::RBracket, 1),
        b'{' => (Kind::LBrace, 1),
        b'}' => (Kind::RBrace, 1),
        b',' => (Kind::Comma, 1),
        b'+' => (Kind::Plus, 1),
        b'/' => (Kind::Slash, 1),
        b':' if next == b'=' => (Kind::ColonEq, 2),
        b':' if next == b':' => (Kind::ColonColon, 2),
        b':' => (Kind::Colon, 1),
        b'=' if next == b'=' => (Kind::EqEq, 2),
        b'=' => (Kind::Eq, 1),
        b'!' if next == b'=' => (Kind::BangEq, 2),
        b'!' => (Kind::Bang, 1),
        b'|' if next == b'|' => (Kind::OrOr, 2),
        b'|' => (Kind::Pipe, 1),
        b'&' if next == b'&' => (Kind::AndAnd, 2),
        b'.' if next == b'.' => (Kind::DotDot, 2),
        _ => match src.get(p..limit).and_then(|s| s.chars().next()) {
            Some(c) => (Kind::Error(LexError::Char(c)), c.len_utf8()),
            None => (Kind::Error(LexError::Char(char::REPLACEMENT_CHARACTER)), 1),
        },
    };
    Token { kind, start, end: (start + len).min(limit) }
}

/// Lexes an integer or float starting at `start` (a digit, or `-` followed by a digit).
///
/// A `.` only continues the number when a digit follows, so `1..16` is the
/// integer `1` followed by `..`.
fn number(src: &str, start: usize, limit: usize) -> (Kind, usize) {
    let b = src.as_bytes();
    let mut p = start;
    if b[p] == b'-' {
        p += 1;
    }
    while p < limit && b[p].is_ascii_digit() {
        p += 1;
    }
    let mut float = false;
    if p + 1 < limit && b[p] == b'.' && b[p + 1].is_ascii_digit() {
        float = true;
        p += 1;
        while p < limit && b[p].is_ascii_digit() {
            p += 1;
        }
    }
    if p < limit && is_ident_start(b[p]) {
        while p < limit && is_ident_continue(b[p]) {
            p += 1;
        }
        return (Kind::Error(LexError::BadNumber), p - start);
    }
    let text = src.get(start..p).unwrap_or("");
    let kind = if float {
        match text.parse::<f64>() {
            Ok(v) if v.is_finite() => Kind::Float(v),
            _ => Kind::Error(LexError::FloatRange),
        }
    } else {
        match text.parse::<i64>() {
            Ok(v) => Kind::Int(v),
            Err(_) => Kind::Error(LexError::IntRange),
        }
    };
    (kind, p - start)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str, newlines: bool) -> Vec<Kind> {
        let mut out = Vec::new();
        let mut p = 0;
        loop {
            let t = lex(src, p, src.len(), newlines);
            if t.kind == Kind::Eof {
                return out;
            }
            assert!(t.end > p.min(t.start), "lexer made no progress at {p} in {src:?}");
            out.push(t.kind);
            p = t.end;
        }
    }

    #[test]
    fn punctuation_takes_the_longest_match() {
        use Kind::*;
        assert_eq!(
            kinds(": := :: = == ! != | || && + / -- - ..", true),
            vec![
                Colon, ColonEq, ColonColon, Eq, EqEq, Bang, BangEq, Pipe, OrOr, AndAnd, Plus, Slash, DashDash, Dash,
                DotDot
            ]
        );
        assert_eq!(kinds("()[]{},", true), vec![LParen, RParen, LBracket, RBracket, LBrace, RBrace, Comma]);
    }

    #[test]
    fn ranges_are_not_floats() {
        use Kind::*;
        assert_eq!(kinds("1..16", true), vec![Int(1), DotDot, Int(16)]);
        assert_eq!(kinds("1..", true), vec![Int(1), DotDot]);
        assert_eq!(kinds("..16", true), vec![DotDot, Int(16)]);
        assert_eq!(kinds("-5..5", true), vec![Int(-5), DotDot, Int(5)]);
        assert_eq!(kinds("0.0..1.0", true), vec![Float(0.0), DotDot, Float(1.0)]);
        assert_eq!(kinds("-0.25 1.5 42 -7", true), vec![Float(-0.25), Float(1.5), Int(42), Int(-7)]);
    }

    #[test]
    fn identifiers_may_contain_dashes() {
        use Kind::*;
        let src = "--dry-run -n: int = 1";
        assert_eq!(kinds(src, true), vec![DashDash, Ident, Dash, Ident, Colon, Ident, Eq, Int(1)]);
        let t = lex(src, 2, src.len(), true);
        assert_eq!(&src[t.start..t.end], "dry-run");
    }

    #[test]
    fn newlines_and_comments() {
        use Kind::*;
        assert_eq!(kinds("a # c\r\nb\n", true), vec![Ident, Newline, Ident, Newline]);
        assert_eq!(kinds("a # c\r\nb\n", false), vec![Ident, Ident]);
        let t = lex("a\r\nb", 1, 4, true);
        assert_eq!((t.kind, t.start, t.end), (Newline, 1, 3));
    }

    #[test]
    fn lexical_errors() {
        use Kind::*;
        assert_eq!(kinds("1e5", true), vec![Error(LexError::BadNumber)]);
        assert_eq!(kinds("99999999999999999999", true), vec![Error(LexError::IntRange)]);
        assert_eq!(kinds("-9223372036854775808", true), vec![Int(i64::MIN)]);
        assert_eq!(
            kinds("& é .", true),
            vec![Error(LexError::Char('&')), Error(LexError::Char('é')), Error(LexError::Char('.'))]
        );
    }

    #[test]
    fn the_limit_is_respected() {
        let t = lex("abc def", 0, 2, true);
        assert_eq!((t.kind, t.start, t.end), (Kind::Ident, 0, 2));
        let t = lex("abc def", 2, 2, true);
        assert_eq!(t.kind, Kind::Eof);
        let t = lex("a::b", 1, 2, true);
        assert_eq!((t.kind, t.end), (Kind::Colon, 2));
    }
}
