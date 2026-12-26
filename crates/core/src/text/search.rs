//! Search a page's text (#127).
//!
//! The page's characters in reading order are matched against the query,
//! case-insensitively unless asked otherwise. Runs of whitespace match
//! one space, a line break matches a space, and a hyphen that ends a line
//! inside a block may be skipped (`exam-` / `ple` matches "example" as
//! well as "exam-ple"). Each match comes back as one quad per line it
//! touches, in displayed-page coordinates.

use super::{Quad, TextPage};

/// What [`TextPage::search`] does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SearchOptions {
    /// Match case exactly. Default false.
    pub case_sensitive: bool,
}

/// One unit of the searchable text: a character (lowercased unless case
/// matters) and where it came from (`(block, line, char)`), or `None` for
/// a space standing in for a line break.
pub(super) struct Unit {
    pub(super) c: char,
    pub(super) at: Option<(usize, usize, usize)>,
    /// A hyphen ending a line inside a block: a match may skip it.
    pub(super) soft: bool,
}

fn fold(c: char, case_sensitive: bool, out: &mut Vec<char>) {
    if case_sensitive {
        out.push(c);
    } else {
        out.extend(c.to_lowercase());
    }
}

/// The query: folded by `fold`, whitespace collapsed, trimmed.
pub(super) fn needle(query: &str, fold: impl Fn(char, &mut Vec<char>)) -> Vec<char> {
    let mut needle: Vec<char> = Vec::new();
    for c in query.chars() {
        if c.is_whitespace() {
            if needle.last().is_some_and(|l| *l != ' ') {
                needle.push(' ');
            }
        } else {
            fold(c, &mut needle);
        }
    }
    while needle.last() == Some(&' ') {
        needle.pop();
    }
    needle
}

impl TextPage {
    /// Every match of `query`, in reading order, as quads: one per line a
    /// match touches, spanning its characters on that line. An empty (or
    /// all-space) query matches nothing.
    pub fn search(&self, query: &str, opts: &SearchOptions) -> Vec<Vec<Quad>> {
        let needle = needle(query, |c, out| fold(c, opts.case_sensitive, out));
        if needle.is_empty() {
            return Vec::new();
        }
        let units = self.units(|c, out| fold(c, opts.case_sensitive, out));
        let mut out = Vec::new();
        let mut i = 0usize;
        while i < units.len() {
            let mut hit = Vec::new();
            match match_at(&units, i, &needle, 0, &mut hit) {
                Some(end) if hit.iter().any(Option::is_some) => {
                    out.push(self.quads(&hit));
                    i = end.max(i.saturating_add(1));
                }
                _ => i = i.saturating_add(1),
            }
        }
        out
    }

    /// The page as searchable units, each character folded by `fold`.
    pub(super) fn units(&self, fold: impl Fn(char, &mut Vec<char>)) -> Vec<Unit> {
        let mut units: Vec<Unit> = Vec::new();
        let mut folded = Vec::new();
        for (bi, b) in self.blocks.iter().enumerate() {
            for (li, l) in b.lines.iter().enumerate() {
                for (ci, ch) in l.chars.iter().enumerate() {
                    if ch.c.is_whitespace() {
                        if units.last().is_some_and(|u| u.c != ' ') {
                            units.push(Unit {
                                c: ' ',
                                at: Some((bi, li, ci)),
                                soft: false,
                            });
                        }
                        continue;
                    }
                    folded.clear();
                    fold(ch.c, &mut folded);
                    for c in &folded {
                        units.push(Unit {
                            c: *c,
                            at: Some((bi, li, ci)),
                            soft: false,
                        });
                    }
                }
                // Trailing spaces go; then the line break.
                while units.last().is_some_and(|u| u.c == ' ') {
                    units.pop();
                }
                let more_in_block = li.saturating_add(1) < b.lines.len();
                match units.last_mut() {
                    Some(u) if more_in_block && matches!(u.c, '-' | '\u{AD}' | '\u{2010}') => {
                        u.soft = true;
                    }
                    Some(_) => units.push(Unit {
                        c: ' ',
                        at: None,
                        soft: false,
                    }),
                    None => {}
                }
            }
        }
        units
    }

    /// One quad per line among the matched characters.
    pub(super) fn quads(&self, hit: &[Option<(usize, usize, usize)>]) -> Vec<Quad> {
        let mut out: Vec<Quad> = Vec::new();
        let mut run: Option<(usize, usize, usize, usize)> = None;
        let flush = |run: Option<(usize, usize, usize, usize)>, out: &mut Vec<Quad>| {
            let Some((b, l, first, last)) = run else {
                return;
            };
            let line = self.blocks.get(b).and_then(|b| b.lines.get(l));
            if let (Some(f), Some(e)) = (
                line.and_then(|l| l.chars.get(first)),
                line.and_then(|l| l.chars.get(last)),
            ) {
                out.push([f.quad[0], e.quad[1], e.quad[2], f.quad[3]]);
            }
        };
        for &(b, l, c) in hit.iter().flatten() {
            run = match run {
                Some((rb, rl, first, last)) if rb == b && rl == l => {
                    Some((rb, rl, first.min(c), last.max(c)))
                }
                prev => {
                    flush(prev, &mut out);
                    Some((b, l, c, c))
                }
            };
        }
        flush(run, &mut out);
        out
    }
}

/// Match `needle[j..]` at `units[i..]`, recording each consumed unit's
/// source in `hit`; the end index on success. A soft hyphen is matched by
/// a `-` in the needle or skipped.
fn match_at(
    units: &[Unit],
    i: usize,
    needle: &[char],
    j: usize,
    hit: &mut Vec<Option<(usize, usize, usize)>>,
) -> Option<usize> {
    let (mut i, mut j) = (i, j);
    loop {
        let Some(&want) = needle.get(j) else {
            return Some(i);
        };
        let u = units.get(i)?;
        if u.soft {
            let mark = hit.len();
            if want == u.c || matches!(want, '-' | '\u{AD}' | '\u{2010}') {
                hit.push(u.at);
                if let Some(end) =
                    match_at(units, i.saturating_add(1), needle, j.saturating_add(1), hit)
                {
                    return Some(end);
                }
                hit.truncate(mark);
            }
            // Skip the hyphen.
            i = i.saturating_add(1);
            continue;
        }
        if u.c != want {
            return None;
        }
        hit.push(u.at);
        i = i.saturating_add(1);
        j = j.saturating_add(1);
    }
}
