//! Page selections as typed on the command line.

use std::path::{Path, PathBuf};

use crate::error::{Context, Error, Result};
use crate::io::Input;

/// The 0-based pages of `input` that `ranges` names, all of them without.
pub fn select(input: &Input, ranges: Option<&str>) -> Result<Vec<usize>> {
    let count = input.doc.pages().context(&input.name)?.len();
    if count == 0 {
        return Err(Error::about(&input.name, "the document has no pages"));
    }
    match ranges {
        Some(ranges) => parse(ranges, count).context(&input.name),
        None => Ok((0..count).collect()),
    }
}

/// The engine's page ranges, plus `last` for the last page.
fn parse(ranges: &str, count: usize) -> quire_pdf::Result<Vec<usize>> {
    let end = |e: &str| match e.trim() {
        "last" => count.to_string(),
        _ => e.to_owned(),
    };
    let ranges: Vec<String> = ranges
        .split(',')
        .map(|part| part.split('-').map(end).collect::<Vec<_>>().join("-"))
        .collect();
    quire_pdf::parse_page_ranges(&ranges.join(","), count)
}

/// `pages` without repeats, in the order first named.
pub fn unique(mut pages: Vec<usize>) -> Vec<usize> {
    let mut seen = std::collections::HashSet::new();
    pages.retain(|p| seen.insert(*p));
    pages
}

/// Split a `file.pdf:1-3` argument into the file and its ranges. A name
/// that exists as a whole is a file, colons and all.
pub fn split_suffix(arg: &Path) -> (PathBuf, Option<String>) {
    if !arg.exists()
        && let Some((file, ranges)) = arg.to_str().and_then(|s| s.rsplit_once(':'))
        && !file.is_empty()
        && is_ranges(ranges)
    {
        return (PathBuf::from(file), Some(ranges.to_owned()));
    }
    (arg.to_owned(), None)
}

fn is_ranges(s: &str) -> bool {
    !s.is_empty()
        && s.replace("last", "0")
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, ',' | '-' | ' '))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn last_is_the_last_page() {
        assert_eq!(parse("last", 3).unwrap(), [2]);
        assert_eq!(parse("2-last, 1", 3).unwrap(), [1, 2, 0]);
        assert_eq!(parse("last-1", 3).unwrap(), [2, 1, 0]);
        assert!(parse("lastlast", 3).is_err());
        assert!(parse("4", 3).is_err());
    }

    #[test]
    fn suffixes() {
        let split = |s: &str| split_suffix(Path::new(s));
        assert_eq!(split("a.pdf:1-3,5").1.as_deref(), Some("1-3,5"));
        assert_eq!(split("a.pdf:last").0, Path::new("a.pdf"));
        assert_eq!(split("C:\\a.pdf"), (PathBuf::from("C:\\a.pdf"), None));
        assert_eq!(split("C:\\a.pdf:2").0, Path::new("C:\\a.pdf"));
        assert_eq!(split("a.pdf:").1, None);
        assert_eq!(split(":3").1, None);
    }
}
