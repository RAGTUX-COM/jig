//! Did-you-mean suggestions.

/// Optimal string alignment distance: edits, where swapping two adjacent
/// characters counts as one.
pub(crate) fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev2: Vec<usize> = vec![0; b.len() + 1];
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur: Vec<usize> = vec![0; b.len() + 1];
    for i in 1..=a.len() {
        cur[0] = i;
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(prev2[j - 2] + 1);
            }
            cur[j] = best;
        }
        std::mem::swap(&mut prev2, &mut prev);
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

/// The candidates that `input` was most plausibly meant to be, best first,
/// at most `limit` of them.
///
/// A candidate qualifies when it differs only by case, when `input` is a
/// prefix of it (at least two characters), or when it is within a third of
/// its length in edits.
pub(crate) fn similar<'a>(input: &str, candidates: impl IntoIterator<Item = &'a str>, limit: usize) -> Vec<String> {
    let lower = input.to_lowercase();
    let len = input.chars().count();
    let mut scored: Vec<(usize, usize, &str)> = Vec::new();
    for (index, candidate) in candidates.into_iter().enumerate() {
        if candidate == input || scored.iter().any(|(_, _, c)| *c == candidate) {
            continue;
        }
        let cand_lower = candidate.to_lowercase();
        let score = if cand_lower == lower {
            Some(0)
        } else if len >= 2 && cand_lower.starts_with(&lower) {
            Some(1)
        } else {
            let d = distance(&lower, &cand_lower);
            let allowed = (len.max(candidate.chars().count()) / 3).max(1);
            (d <= allowed).then_some(d + 1)
        };
        if let Some(score) = score {
            scored.push((score, index, candidate));
        }
    }
    scored.sort();
    scored.into_iter().take(limit).map(|(_, _, c)| c.to_string()).collect()
}

/// The single best candidate, if any.
pub(crate) fn closest<'a>(input: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<String> {
    similar(input, candidates, 1).pop()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distances() {
        assert_eq!(distance("build", "build"), 0);
        assert_eq!(distance("biuld", "build"), 1);
        assert_eq!(distance("bild", "build"), 1);
        assert_eq!(distance("", "abc"), 3);
        assert_eq!(distance("kitten", "sitting"), 3);
        assert_eq!(distance("日本", "日本語"), 1);
    }

    #[test]
    fn suggests_close_names_only() {
        let names = ["build", "test", "deploy", "fmt", "greet", "clean", "check"];
        assert_eq!(closest("biuld", names), Some("build".to_string()));
        assert_eq!(closest("delpoy", names), Some("deploy".to_string()));
        assert_eq!(closest("Build", names), Some("build".to_string()));
        assert_eq!(closest("dep", names), Some("deploy".to_string()));
        assert_eq!(closest("zzz", names), None);
        assert_eq!(closest("x", names), None);
    }

    #[test]
    fn orders_by_closeness_then_declaration() {
        let names = ["check", "clean", "chuck"];
        assert_eq!(similar("chick", names, 3), ["check", "chuck"]);
        assert_eq!(similar("cle", names, 3), ["clean"]);
        assert_eq!(similar("chack", names, 1), ["check"]);
    }

    #[test]
    fn short_inputs_need_a_single_edit() {
        assert_eq!(closest("qa", ["dev", "staging", "prod"]), None);
        assert_eq!(closest("dv", ["dev", "staging", "prod"]), Some("dev".to_string()));
        assert_eq!(closest("stagin", ["dev", "staging", "prod"]), Some("staging".to_string()));
    }
}
