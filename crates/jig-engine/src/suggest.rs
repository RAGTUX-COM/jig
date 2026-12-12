//! Did-you-mean suggestions.

/// Optimal string alignment distance (edits and adjacent transpositions).
fn distance(a: &str, b: &str) -> usize {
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

fn normalise(s: &str) -> String {
    s.to_lowercase().replace('_', "-")
}

/// The candidate closest to `name`, if any is close enough to be a likely typo.
pub(crate) fn closest<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let wanted = normalise(name);
    let limit = wanted.chars().count().max(3) / 3;
    let mut best: Option<(usize, &str)> = None;
    let length = wanted.chars().count();
    // Among very many names a suggestion is a guess at best, and comparing
    // with each of them is slow: only the first thousand are looked at.
    for candidate in candidates.into_iter().take(1000) {
        // A name of a very different length cannot be close: skip the
        // (quadratic) comparison for it.
        if candidate == name || candidate.chars().count().abs_diff(length) > limit {
            continue;
        }
        let d = distance(&wanted, &normalise(candidate));
        if d <= limit && best.is_none_or(|(b, _)| d < b) {
            best = Some((d, candidate));
        }
    }
    best.map(|(_, c)| c)
}

/// `did you mean `x`?` for the closest candidate.
pub(crate) fn did_you_mean<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<String> {
    closest(name, candidates).map(|c| format!("did you mean `{c}`?"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distances() {
        assert_eq!(distance("", "abc"), 3);
        assert_eq!(distance("abc", "abc"), 0);
        assert_eq!(distance("biuld", "build"), 1);
        assert_eq!(distance("kitten", "sitting"), 3);
    }

    #[test]
    fn suggestions() {
        let names = ["build", "test", "deploy", "dry-run"];
        assert_eq!(closest("biuld", names), Some("build"));
        assert_eq!(closest("tset", names), Some("test"));
        assert_eq!(closest("dry_run", names), Some("dry-run"));
        assert_eq!(closest("Deploy", names), Some("deploy"));
        assert_eq!(closest("zzz", names), None);
        assert_eq!(closest("x", names), None);
        assert_eq!(closest("build", names), None, "an exact match is not a suggestion");
        assert_eq!(did_you_mean("depoly", names).as_deref(), Some("did you mean `deploy`?"));
    }
}
