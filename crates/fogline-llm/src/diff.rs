//! Line numbers for diffs: shown to the model, and used to check the ones it returns.
//!
//! A unified diff only numbers the first line of each hunk. Models count from there and are often
//! off by several lines, so the briefing prompt numbers every line instead.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use crate::RiskySpot;

/// One line of a unified diff.
enum DiffLine<'a> {
    /// Added (`+`) or unchanged (` `) line with its number in the new file.
    New { marker: char, line: u32, code: &'a str },
    /// Removed line, which has no number in the new file.
    Removed { code: &'a str },
    /// Start of a file, with its path after the change.
    File { path: &'a str, raw: &'a str },
    /// Anything else: hunk headers, index lines, notes.
    Other { raw: &'a str },
}

/// Split `diff` into lines and number the ones inside hunks.
///
/// Accepts full `git diff` output as well as hunks after a bare `diff --git` line. Text without
/// hunk headers passes through unnumbered.
fn parse(diff: &str) -> impl Iterator<Item = DiffLine<'_>> {
    // Lines left in the current hunk: old file, new file.
    let mut left = (0_u32, 0_u32);
    let mut next_line = 0_u32;
    diff.lines().map(move |raw| {
        if left != (0, 0) {
            match raw.chars().next() {
                Some('+') if left.1 > 0 => {
                    let line = next_line;
                    next_line = next_line.saturating_add(1);
                    left.1 -= 1;
                    return DiffLine::New { marker: '+', line, code: &raw[1..] };
                }
                Some('-') if left.0 > 0 => {
                    left.0 -= 1;
                    return DiffLine::Removed { code: &raw[1..] };
                }
                // Some tools strip the space from an empty unchanged line.
                Some(' ') | None if left.0 > 0 && left.1 > 0 => {
                    let line = next_line;
                    next_line = next_line.saturating_add(1);
                    left = (left.0 - 1, left.1 - 1);
                    return DiffLine::New { marker: ' ', line, code: raw.get(1..).unwrap_or("") };
                }
                // "\ No newline at end of file"
                Some('\\') => return DiffLine::Other { raw },
                _ => left = (0, 0),
            }
        }
        if let Some((old_len, new_start, new_len)) = parse_hunk_header(raw) {
            left = (old_len, new_len);
            next_line = new_start;
            return DiffLine::Other { raw };
        }
        match new_path(raw) {
            Some(path) => DiffLine::File { path, raw },
            None => DiffLine::Other { raw },
        }
    })
}

/// `(old length, new start, new length)` of `@@ -a,b +c,d @@`. A left out length means 1.
fn parse_hunk_header(raw: &str) -> Option<(u32, u32, u32)> {
    let (old, rest) = raw.strip_prefix("@@ -")?.split_once(" +")?;
    let (new, _) = rest.split_once(" @@")?;
    let range = |text: &str| -> Option<(u32, u32)> {
        match text.split_once(',') {
            Some((start, len)) => Some((start.parse().ok()?, len.parse().ok()?)),
            None => Some((text.parse().ok()?, 1)),
        }
    };
    let (_, old_len) = range(old)?;
    let (new_start, new_len) = range(new)?;
    Some((old_len, new_start, new_len))
}

/// Path after the change, from a `diff --git a/x b/y` or `+++ b/y` line.
fn new_path(raw: &str) -> Option<&str> {
    let path = if let Some(paths) = raw.strip_prefix("diff --git a/") {
        paths.rsplit_once(" b/")?.1
    } else {
        raw.strip_prefix("+++ ")?.trim_end()
    };
    let path = path.strip_prefix("b/").unwrap_or(path);
    (!path.is_empty() && path != "/dev/null").then_some(path)
}

/// Write each line's number in the new file into `diff`: `+42| added`, ` 43| unchanged`,
/// `-| removed`. Everything outside a hunk stays as it is.
#[must_use]
pub fn number_diff_lines(diff: &str) -> String {
    let mut out = String::with_capacity(diff.len() + diff.len() / 4);
    for item in parse(diff) {
        let _ = match item {
            DiffLine::New { marker, line, code } => writeln!(out, "{marker}{line}| {code}"),
            DiffLine::Removed { code } => writeln!(out, "-| {code}"),
            DiffLine::File { raw, .. } | DiffLine::Other { raw } => writeln!(out, "{raw}"),
        };
    }
    out.truncate(out.trim_end_matches('\n').len());
    out
}

/// Check risky spots against the diff the model was given.
///
/// A spot in a file that is not in the diff is dropped, because the model never saw that file. A
/// line number the diff doesn't show is removed and the spot stays, since a wrong number sends the
/// reader to the wrong place. A diff that names no file at all can't be checked, so its spots are
/// kept without a line number.
pub(crate) fn check_spots(spots: Vec<RiskySpot>, diff: &str) -> Vec<RiskySpot> {
    let mut shown: BTreeMap<&str, BTreeSet<u32>> = BTreeMap::new();
    let mut current = None;
    for item in parse(diff) {
        match item {
            DiffLine::File { path, .. } => {
                shown.entry(path).or_default();
                current = Some(path);
            }
            DiffLine::New { line, .. } => {
                if let Some(path) = current {
                    shown.entry(path).or_default().insert(line);
                }
            }
            DiffLine::Removed { .. } | DiffLine::Other { .. } => {}
        }
    }
    spots
        .into_iter()
        .filter_map(|mut spot| {
            if shown.is_empty() {
                spot.line = None;
                return Some(spot);
            }
            let named = spot.file.trim();
            let (path, lines) = [Some(named), named.strip_prefix("b/"), named.strip_prefix("./")]
                .into_iter()
                .flatten()
                .find_map(|name| shown.get_key_value(name))?;
            spot.line = spot.line.filter(|line| lines.contains(line));
            spot.file = (*path).to_string();
            Some(spot)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "diff --git a/src/pay.rs b/src/pay.rs\n\
        @@ -10,4 +10,5 @@ fn charge() {\n \
        let a = 1;\n\
        -    old();\n\
        +    new();\n\
        +    ++ plus();\n \
        end();\n\
        @@ -50 +51,2 @@\n \
        tail();\n\
        +more();\n\
        \\ No newline at end of file\n\
        diff --git a/old name.rs b/new name.rs\n\
        @@ -0,0 +1 @@\n\
        +++ b/not-a-header\n";

    fn spot(file: &str, line: Option<u32>) -> RiskySpot {
        RiskySpot { file: file.to_string(), line, reason: "r".to_string() }
    }

    #[test]
    fn numbers_every_line_of_every_hunk() {
        assert_eq!(
            number_diff_lines(DIFF),
            "diff --git a/src/pay.rs b/src/pay.rs\n\
             @@ -10,4 +10,5 @@ fn charge() {\n \
             10| let a = 1;\n\
             -|     old();\n\
             +11|     new();\n\
             +12|     ++ plus();\n \
             13| end();\n\
             @@ -50 +51,2 @@\n \
             51| tail();\n\
             +52| more();\n\
             \\ No newline at end of file\n\
             diff --git a/old name.rs b/new name.rs\n\
             @@ -0,0 +1 @@\n\
             +1| ++ b/not-a-header"
        );
    }

    #[test]
    fn text_without_hunks_is_unchanged() {
        for text in ["", "+retry();", "--- a/x.rs\n+++ b/x.rs\n+ let é = 1;", "@@ broken @@\n+x"] {
            assert_eq!(number_diff_lines(text), text);
        }
    }

    #[test]
    fn huge_or_wrong_hunk_headers_do_not_panic() {
        let max = u32::MAX;
        let diff = format!("@@ -1,{max} +{max},{max} @@\n+a\n+b\ndiff --git a/x b/x\n+c");
        assert_eq!(
            number_diff_lines(&diff),
            format!("@@ -1,{max} +{max},{max} @@\n+{max}| a\n+{max}| b\ndiff --git a/x b/x\n+c")
        );
    }

    #[test]
    fn keeps_shown_lines_and_drops_wrong_ones() {
        let checked = check_spots(
            vec![
                spot("src/pay.rs", Some(11)),
                spot("b/src/pay.rs", Some(51)),
                spot("./src/pay.rs", Some(30)),
                spot("new name.rs", None),
                spot("src/never_shown.rs", Some(1)),
                spot("old name.rs", Some(1)),
            ],
            DIFF,
        );
        assert_eq!(
            checked,
            vec![
                spot("src/pay.rs", Some(11)),
                spot("src/pay.rs", Some(51)),
                spot("src/pay.rs", None),
                spot("new name.rs", None),
            ]
        );
    }

    #[test]
    fn a_diff_without_file_names_keeps_spots_but_no_line() {
        assert_eq!(check_spots(vec![spot("a.rs", Some(3))], "+x"), vec![spot("a.rs", None)]);
    }
}
