//! `.env` file parsing.

/// Parse the text of a dotenv file into `(name, value)` pairs, in order.
///
/// Accepted lines: blank, `# comment`, `NAME=value` and `export NAME=value`.
/// A value may be bare (trimmed; ` #` starts a comment), single-quoted
/// (verbatim) or double-quoted (with `\n \t \r \\ \"` escapes).
pub(crate) fn parse(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").map_or(line, str::trim_start);
        let bad = || format!("line {}: expected `NAME=value`", index + 1);
        let (name, value) = line.split_once('=').ok_or_else(bad)?;
        let name = name.trim();
        let valid_name = !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
        if !valid_name {
            return Err(bad());
        }
        let value = parse_value(value.trim()).ok_or_else(|| format!("line {}: unterminated quote", index + 1))?;
        out.push((name.to_string(), value));
    }
    Ok(out)
}

fn parse_value(raw: &str) -> Option<String> {
    if let Some(rest) = raw.strip_prefix('\'') {
        let end = rest.find('\'')?;
        return Some(rest[..end].to_string());
    }
    if let Some(rest) = raw.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = rest.chars();
        loop {
            match chars.next()? {
                '"' => return Some(out),
                '\\' => match chars.next()? {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    'r' => out.push('\r'),
                    other => out.push(other),
                },
                c => out.push(c),
            }
        }
    }
    let value = match raw.find(" #") {
        Some(at) => &raw[..at],
        None => raw,
    };
    Some(value.trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(text: &str) -> Vec<(String, String)> {
        parse(text).unwrap()
    }

    #[test]
    fn parses_common_forms() {
        let text = "# comment\n\nA=1\nexport B = two words  # trailing\nC='single $x # kept'\nD=\"line\\nbreak \\\"q\\\"\"\nE=\nF=a=b\r\n";
        assert_eq!(
            pairs(text),
            vec![
                ("A".to_string(), "1".to_string()),
                ("B".to_string(), "two words".to_string()),
                ("C".to_string(), "single $x # kept".to_string()),
                ("D".to_string(), "line\nbreak \"q\"".to_string()),
                ("E".to_string(), String::new()),
                ("F".to_string(), "a=b".to_string()),
            ]
        );
    }

    #[test]
    fn rejects_malformed_lines() {
        assert_eq!(parse("A=1\nnonsense\n").unwrap_err(), "line 2: expected `NAME=value`");
        assert_eq!(parse("1A=x").unwrap_err(), "line 1: expected `NAME=value`");
        assert_eq!(parse("A='open").unwrap_err(), "line 1: unterminated quote");
        assert_eq!(parse("A=\"open").unwrap_err(), "line 1: unterminated quote");
    }
}
