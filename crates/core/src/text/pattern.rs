//! Search with a regular expression, or ignoring accents (D296).
//!
//! The same searches as the JavaScript and Python bindings make (D272), in
//! the engine: what a pattern sees, and what counts as an accent, are
//! theirs. A pattern is in the syntax of the [`regex`] crate.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};
use unicode_normalization::UnicodeNormalization;

use super::search::{Unit, needle};
use super::{Quad, SearchOptions, TextChar, TextPage, lowercase};
use crate::error::{Error, ErrorKind, Result};

/// The most a compiled pattern may take, in bytes.
const SIZE_LIMIT: usize = 10 << 20;

/// How [`TextPattern::new`] reads a pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PatternOptions {
    /// Match case exactly, as in [`SearchOptions`]. Default false. A
    /// pattern's own `(?i)` and `(?-i)` still apply.
    pub case_sensitive: bool,
    /// Keep line breaks, and let `^` and `$` match at them. Default false,
    /// when a line break reads as a space. `(?m)` in a pattern changes `^`
    /// and `$` only: it doesn't keep the breaks.
    pub multi_line: bool,
    /// Take the accents off the page's text and off the pattern's literal
    /// characters, so that `cafe` finds "Café". Escapes (`\u00e9`,
    /// `\x{e9}`) stay as written. Default false.
    pub ignore_accents: bool,
}

/// A regular expression to search pages with ([`TextPage::search_pattern`]),
/// in the syntax of the [`regex`] crate.
///
/// Matching doesn't backtrack, so unlike in the JavaScript and Python
/// versions of this search, an untrusted pattern can't hang it with
/// exponential time: each match takes time in proportion to the pattern's
/// size times the text's length (finding every match, at worst that times
/// the length again), and the compiled pattern is limited to 10 MB. A
/// caller taking patterns from strangers should still limit their length.
#[derive(Debug, Clone)]
pub struct TextPattern {
    regex: Regex,
    multi_line: bool,
    ignore_accents: bool,
}

impl TextPattern {
    /// Compile `pattern`. A pattern that isn't valid, or compiles to more
    /// than the size limit, is an [`ErrorKind::InvalidArgument`] error
    /// with the [`regex`] crate's message.
    pub fn new(pattern: &str, opts: &PatternOptions) -> Result<TextPattern> {
        let source = if opts.ignore_accents {
            unaccented_source(pattern)
        } else {
            pattern.to_owned()
        };
        let regex = RegexBuilder::new(&source)
            .case_insensitive(!opts.case_sensitive)
            .multi_line(opts.multi_line)
            .size_limit(SIZE_LIMIT)
            .build()
            .map_err(|e| Error::new(ErrorKind::InvalidArgument, e.to_string()))?;
        Ok(TextPattern {
            regex,
            multi_line: opts.multi_line,
            ignore_accents: opts.ignore_accents,
        })
    }
}

/// Where a character of the page is: `(block, line, char)`.
type At = Option<(usize, usize, usize)>;

/// A hyphen that can end a broken word.
fn hyphen(c: char) -> bool {
    matches!(c, '-' | '\u{AD}' | '\u{2010}')
}

impl TextPage {
    /// Every match of `pattern`, in reading order, as quads: one per line a
    /// match touches, or more where a line mixes directions and other text
    /// stands between its parts. The pattern sees the page as one string,
    /// words hyphenated across lines joined as in
    /// [`TextPage::text_dehyphenated`], each run of whitespace one space
    /// (with `multi_line`, one `\n` if it holds a line break), and none at
    /// either end. Without `multi_line`, the break after another hyphen that
    /// ends a line inside a block goes too, if a character comes before it
    /// (`555-` / `1234` reads `555-1234`). Matches of nothing, or of spaces
    /// only, are skipped.
    pub fn search_pattern(&self, pattern: &TextPattern) -> Vec<Vec<Quad>> {
        let (text, at) = self.dehyphenated();
        let folded = Folded::new(&text, pattern.multi_line, pattern.ignore_accents);
        pattern
            .regex
            .find_iter(&folded.text)
            .filter(|m| !m.as_str().chars().all(char::is_whitespace))
            .filter_map(|m| {
                let first = folded.source(m.start())?;
                let last = folded.source(m.end().checked_sub(1)?)?;
                let quads = self.quads(at.get(first..=last)?);
                (!quads.is_empty()).then_some(quads)
            })
            .collect()
    }

    /// [`TextPage::search`] with the accents of both the page and `query`
    /// ignored, so that "cafe" finds "Café". Accents are those of Latin,
    /// Greek and Cyrillic, Hebrew points and Arabic vowel marks; letters
    /// with no decomposition (`ø`, `ł`) stay.
    pub fn search_ignoring_accents(&self, query: &str, opts: &SearchOptions) -> Vec<Vec<Quad>> {
        let fold = |c: char, out: &mut Vec<char>| {
            if opts.case_sensitive {
                unaccent(c, out);
            } else {
                for l in c.to_lowercase() {
                    unaccent(l, out);
                }
            }
        };
        let needle = needle(query, fold);
        let mut out = Vec::new();
        if needle.is_empty() {
            return out;
        }
        // A character that folds to nothing still counts at a line's end,
        // as in the other bindings: a hyphen before a mark doesn't end its
        // line. Hold its place (page text has no U+0000) while the lines
        // are joined.
        let mut units = self.units(|c, out| {
            let before = out.len();
            fold(c, out);
            if out.len() == before {
                out.push('\0');
            }
        });
        units.retain(|u| u.c != '\0');
        units.dedup_by(|next, last| next.c == ' ' && last.c == ' ');
        let mut tried = HashSet::new();
        let mut i = 0usize;
        while i < units.len() {
            let mut hit = Vec::new();
            match match_at(&units, i, &needle, &mut tried, &mut hit) {
                Some(end) if hit.iter().any(Option::is_some) => {
                    out.push(self.quads(&hit));
                    i = end.max(i.saturating_add(1));
                }
                _ => i = i.saturating_add(1),
            }
        }
        out
    }

    /// The characters of [`TextPage::text_dehyphenated`], and for each the
    /// character of the page whose box a match of it takes: none for a line
    /// break, nor, as in plain search, for all but the first of a run of
    /// spaces or for spaces at a line's ends (unless they follow the last
    /// line's hyphen).
    fn dehyphenated(&self) -> (Vec<char>, Vec<At>) {
        let mut text = Vec::new();
        let mut at: Vec<At> = Vec::new();
        let inked = |c: &TextChar| !c.c.is_whitespace();
        for (bi, b) in self.blocks.iter().enumerate() {
            // Whether the last line lost its hyphen to this one, and
            // whether it ended in one at all.
            let mut join = false;
            let mut after_hyphen = false;
            for (li, l) in b.lines.iter().enumerate() {
                let all = &l.chars;
                let lead = all.iter().position(inked).unwrap_or(all.len());
                let last = all.iter().rposition(inked);
                let first = if after_hyphen { 0 } else { lead };
                after_hyphen = last.and_then(|i| all.get(i)).is_some_and(|c| hyphen(c.c));

                // As `text_dehyphenated` joins.
                let start = if join { lead } else { 0 };
                let chars = all.get(start..).unwrap_or_default();
                let end = chars
                    .iter()
                    .rposition(inked)
                    .map_or(0, |i| i.saturating_add(1));
                let next = b
                    .lines
                    .get(li.saturating_add(1))
                    .and_then(|n| n.chars.iter().find(|c| inked(c)))
                    .map(|c| c.c);
                let back = |n: usize| end.checked_sub(n).and_then(|i| chars.get(i)).map(|c| c.c);
                join = match (back(1), next) {
                    (Some('\u{AD}'), Some(_)) => true,
                    (Some('-' | '\u{2010}'), Some(n)) => {
                        let word = chars.get(..end.saturating_sub(1)).unwrap_or_default();
                        let plain = word
                            .iter()
                            .rev()
                            .take_while(|c| inked(c))
                            .all(|c| !matches!(c.c, '/' | '@' | ':'));
                        plain
                            && lowercase(n)
                            && back(2).is_some_and(|c| c.is_ascii_alphabetic() || !c.is_ascii())
                    }
                    _ => false,
                };
                let kept = if join {
                    chars.get(..end.saturating_sub(1)).unwrap_or_default()
                } else {
                    chars
                };

                for (i, ch) in kept.iter().enumerate() {
                    let ci = start.saturating_add(i);
                    let placed = ci >= first
                        && last.is_some_and(|l| ci <= l)
                        && (inked(ch)
                            || ci
                                .checked_sub(1)
                                .is_none_or(|p| all.get(p).is_some_and(inked)));
                    text.push(ch.c);
                    at.push(placed.then_some((bi, li, ci)));
                }
                if !join {
                    text.push('\n');
                    at.push(None);
                }
            }
            text.push('\n');
            at.push(None);
        }
        (text, at)
    }
}

/// The text a pattern is matched against.
struct Folded {
    text: String,
    /// For each character of `text`: the byte it starts at, and the index
    /// of the character it came from.
    from: Vec<(usize, usize)>,
}

impl Folded {
    /// `page` with each run of whitespace one space, or `\n` with `lines`
    /// if it holds a line break, and none at either end; and without its
    /// accents if `ignore_accents` (`patternText` in search.js).
    fn new(page: &[char], lines: bool, ignore_accents: bool) -> Folded {
        let mut out = Folded {
            text: String::new(),
            from: Vec::new(),
        };
        let mut unaccented = Vec::new();
        let mut i = 0usize;
        while let Some(&c) = page.get(i) {
            let at = i;
            i = i.saturating_add(1);
            if !c.is_whitespace() {
                if ignore_accents {
                    unaccented.clear();
                    unaccent(c, &mut unaccented);
                    for &u in &unaccented {
                        out.push(u, at);
                    }
                } else {
                    out.push(c, at);
                }
                continue;
            }
            // A lone mark inside a run of spaces would fold to nothing.
            let mut breaks = usize::from(c == '\n');
            while let Some(&n) = page.get(i)
                && (n.is_whitespace() || (ignore_accents && is_accent(n)))
            {
                breaks = breaks.saturating_add(usize::from(n == '\n'));
                i = i.saturating_add(1);
            }
            if lines {
                out.push(if breaks > 0 { '\n' } else { ' ' }, at);
                continue;
            }
            // One break after a hyphen that follows a character goes.
            let mut before = page.get(..at).unwrap_or_default().iter().rev();
            let broken = breaks == 1
                && before.next().is_some_and(|&c| hyphen(c))
                && before.next().is_some_and(|c| !c.is_whitespace());
            if !broken {
                out.push(' ', at);
            }
        }
        if out.text.ends_with(char::is_whitespace) {
            out.text.pop();
            out.from.pop();
        }
        if out.text.starts_with(char::is_whitespace) {
            let first = out.text.remove(0).len_utf8();
            out.from.remove(0);
            for f in &mut out.from {
                f.0 = f.0.saturating_sub(first);
            }
        }
        out
    }

    fn push(&mut self, c: char, at: usize) {
        self.from.push((self.text.len(), at));
        self.text.push(c);
    }

    /// Where the character at byte `byte` came from.
    fn source(&self, byte: usize) -> Option<usize> {
        let after = self.from.partition_point(|&(start, _)| start <= byte);
        self.from.get(after.checked_sub(1)?).map(|&(_, at)| at)
    }
}

/// `search::match_at`, remembering the line-end hyphens it has been at, so
/// that a query of hyphens against lines of them doesn't try every pairing,
/// which takes exponential time. `tried` holds `(unit, needle index)` and
/// serves every start on the page: from one of them, all has been tried.
fn match_at(
    units: &[Unit],
    start: usize,
    needle: &[char],
    tried: &mut HashSet<(usize, usize)>,
    hit: &mut Vec<At>,
) -> Option<usize> {
    let (mut i, mut j) = (start, 0usize);
    // Hyphens taken that may be skipped instead: where to go on from.
    let mut back: Vec<(usize, usize, usize)> = Vec::new();
    loop {
        let Some(&want) = needle.get(j) else {
            return Some(i);
        };
        match units.get(i) {
            Some(u) if u.soft => {
                if tried.insert((i, j)) {
                    i = i.saturating_add(1);
                    if want == u.c || hyphen(want) {
                        back.push((i, j, hit.len()));
                        hit.push(u.at);
                        j = j.saturating_add(1);
                    }
                    continue;
                }
            }
            Some(u) if u.c == want => {
                hit.push(u.at);
                i = i.saturating_add(1);
                j = j.saturating_add(1);
                continue;
            }
            _ => {}
        }
        let (to, needle_at, len) = back.pop()?;
        (i, j) = (to, needle_at);
        hit.truncate(len);
    }
}

/// The accents of Latin, Greek and Cyrillic, Hebrew points and Arabic vowel
/// marks. Not every mark: Indic and Thai vowel signs are marks too. Nor
/// U+0338, which turns `=` into `≠`.
fn is_accent(c: char) -> bool {
    matches!(c,
        '\u{300}'..='\u{337}' | '\u{339}'..='\u{36f}' | '\u{483}'..='\u{487}'
        | '\u{591}'..='\u{5bd}' | '\u{5bf}' | '\u{5c1}' | '\u{5c2}' | '\u{5c4}' | '\u{5c5}'
        | '\u{5c7}' | '\u{610}'..='\u{61a}' | '\u{64b}'..='\u{65f}' | '\u{670}'
        | '\u{6d6}'..='\u{6dc}' | '\u{6df}'..='\u{6e4}' | '\u{6e7}' | '\u{6e8}'
        | '\u{6ea}'..='\u{6ed}' | '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}'
        | '\u{20d0}'..='\u{20f0}' | '\u{fe20}'..='\u{fe2f}')
}

/// `c` without its accents (decomposed, the accents dropped, composed
/// again), appended to `out`: unchanged when it has none, nothing when it
/// is one.
fn unaccent(c: char, out: &mut Vec<char>) {
    if !c.is_ascii() && std::iter::once(c).nfd().any(is_accent) {
        out.extend(std::iter::once(c).nfd().filter(|&d| !is_accent(d)).nfc());
    } else {
        out.push(c);
    }
}

fn unaccented(c: char) -> String {
    let mut out = Vec::new();
    unaccent(c, &mut out);
    out.into_iter().collect()
}

/// Above this, only a few compatibility characters have an accent.
const LAST_ACCENTED: char = '\u{1fff}';

/// The characters up to [`LAST_ACCENTED`] with an accent to lose, in order,
/// and what is left of each.
static ACCENTED: LazyLock<Vec<(char, String)>> = LazyLock::new(|| {
    ('\u{80}'..=LAST_ACCENTED)
        .map(|c| (c, unaccented(c)))
        .filter(|(c, u)| !u.is_empty() && !u.chars().eq([*c]))
        .collect()
});

/// What the accented characters from `a` to `b` are without their accents,
/// as items of a class.
fn unaccented_range(a: char, b: char) -> String {
    let from = ACCENTED.partition_point(|(c, _)| *c < a);
    let mut seen = HashSet::new();
    ACCENTED
        .get(from..)
        .unwrap_or_default()
        .iter()
        .take_while(|(c, _)| *c <= b)
        .filter(|(_, u)| seen.insert(u))
        .map(|(_, u)| regex::escape(u))
        .collect()
}

/// A pattern's source, in the `regex` crate's syntax, as far as taking the
/// accents off it needs.
struct Source {
    chars: Vec<char>,
    /// The `x` flag: whitespace and `#` comments are ignored.
    verbose: bool,
}

impl Source {
    fn get(&self, i: usize) -> Option<char> {
        self.chars.get(i).copied()
    }

    /// Past the whitespace and comments at `i`, if the `x` flag is on.
    fn space(&self, mut i: usize) -> usize {
        if !self.verbose {
            return i;
        }
        loop {
            match self.get(i) {
                Some(c) if c.is_whitespace() => i = i.saturating_add(1),
                Some('#') => {
                    while self.get(i).is_some_and(|c| c != '\n') {
                        i = i.saturating_add(1);
                    }
                }
                _ => break,
            }
        }
        i
    }

    /// Past the first `end` at or after `i`, or the source's end.
    fn past(&self, mut i: usize, end: char) -> usize {
        while let Some(c) = self.get(i) {
            i = i.saturating_add(1);
            if c == end {
                break;
            }
        }
        i
    }

    /// Past the escape at `i`, with its digits or braces.
    fn escape(&self, i: usize) -> usize {
        let letter = i.saturating_add(1);
        let after = letter.saturating_add(1).min(self.chars.len());
        let digits = match self.get(letter) {
            Some('x') => 2,
            Some('u') => 4,
            Some('U') => 8,
            Some('p' | 'P') => 1,
            _ => return after,
        };
        let mut i = self.space(after);
        if self.get(i) == Some('{') {
            return self.past(i, '}');
        }
        if matches!(self.get(letter), Some('p' | 'P')) {
            return i.saturating_add(1).min(self.chars.len());
        }
        let mut end = after;
        for _ in 0..digits {
            if !self.get(i).is_some_and(|c| c.is_ascii_hexdigit()) {
                break;
            }
            end = i.saturating_add(1);
            i = self.space(end);
        }
        end
    }

    /// Past a class's start at `i`: `[`, a `^`, and the `-`s or the `]`
    /// that are characters there.
    fn open(&self, i: usize) -> usize {
        let mut i = self.space(i.saturating_add(1));
        if self.get(i) == Some('^') {
            i = self.space(i.saturating_add(1));
        }
        let first = i;
        while self.get(i) == Some('-') {
            i = self.space(i.saturating_add(1));
        }
        if i == first && self.get(i) == Some(']') {
            i = i.saturating_add(1);
        }
        i
    }

    /// Past the ASCII class (`[:alpha:]`) at `i` inside a class, if one is
    /// there.
    fn ascii_class(&self, i: usize) -> Option<usize> {
        const NAMES: [&str; 14] = [
            "alnum", "alpha", "ascii", "blank", "cntrl", "digit", "graph", "lower", "print",
            "punct", "space", "upper", "word", "xdigit",
        ];
        if self.get(i.saturating_add(1)) != Some(':') {
            return None;
        }
        let mut at = i.saturating_add(2);
        if self.get(at) == Some('^') {
            at = at.saturating_add(1);
        }
        NAMES.iter().find_map(|name| {
            let end = at.saturating_add(name.len()).saturating_add(2);
            let found = self.chars.get(at..end)?.iter().copied();
            found.eq(name.chars().chain([':', ']'])).then_some(end)
        })
    }

    /// Past a group's start at `i`, and its flags if it has any, keeping
    /// `verbose` as they set it. `outer` holds what it was outside each
    /// open group. A name stays as written.
    fn group(&mut self, i: usize, outer: &mut Vec<bool>) -> usize {
        let at = self.space(i.saturating_add(1));
        if self.get(at) != Some('?') {
            outer.push(self.verbose);
            return i.saturating_add(1);
        }
        let mut at = at.saturating_add(1);
        match (self.get(at), self.get(at.saturating_add(1))) {
            (Some('<'), _) | (Some('P'), Some('<')) => {
                outer.push(self.verbose);
                return self.past(at, '>');
            }
            _ => {}
        }
        let (mut on, mut verbose) = (true, self.verbose);
        while let Some(c) = self.get(at) {
            at = at.saturating_add(1);
            match c {
                '-' => on = false,
                'x' => verbose = on,
                ':' => {
                    outer.push(self.verbose);
                    break;
                }
                ')' => break,
                _ => {}
            }
        }
        self.verbose = verbose;
        at
    }
}

/// A pattern's source without accents (`unaccentedSource` in search.js).
/// Escapes stay as written. A range in a class also stays, after what its
/// characters are without their accents (`[À-Ö]` would otherwise turn into
/// `[A-O]`). A lone mark becomes an empty group, so that a quantifier after
/// it still has its own operand; in a class it stays, and matches nothing.
fn unaccented_source(pattern: &str) -> String {
    let mut source = Source {
        chars: pattern.chars().collect(),
        verbose: false,
    };
    let mut out = String::with_capacity(pattern.len());
    let mut outer = Vec::new();
    // Open classes: they nest.
    let mut depth = 0usize;
    let mut i = 0usize;
    while let Some(c) = source.get(i) {
        let start = i;
        let after_space = source.space(i);
        if after_space > i {
            i = after_space;
        } else if depth > 0 {
            match c {
                '[' => {
                    if let Some(end) = source.ascii_class(i) {
                        i = end;
                    } else {
                        i = source.open(i);
                        depth = depth.saturating_add(1);
                    }
                }
                ']' => {
                    depth = depth.saturating_sub(1);
                    i = i.saturating_add(1);
                }
                // A set operation.
                '&' | '-' | '~' if source.get(i.saturating_add(1)) == Some(c) => {
                    i = i.saturating_add(2);
                }
                _ => {
                    let item = |i: usize| match source.get(i) {
                        Some('\\') => (source.escape(i), None),
                        c => (i.saturating_add(usize::from(c.is_some())), c),
                    };
                    let (end, first) = item(i);
                    let dash = source.space(end);
                    let next = source.space(dash.saturating_add(1));
                    if source.get(dash) == Some('-') && !matches!(source.get(next), Some(']' | '-'))
                    {
                        let (end, last) = item(next);
                        if let (Some(a), Some(b)) = (first, last) {
                            out.push_str(&unaccented_range(a, b));
                        }
                        i = end;
                    } else {
                        i = end;
                        if let Some(c) = first {
                            let u = unaccented(c);
                            if !u.is_empty() && !u.chars().eq([c]) {
                                out.push_str(&regex::escape(&u));
                                continue;
                            }
                        }
                    }
                }
            }
        } else {
            match c {
                '\\' => i = source.escape(i),
                '[' => {
                    i = source.open(i);
                    depth = 1;
                }
                '(' => i = source.group(i, &mut outer),
                ')' => {
                    source.verbose = outer.pop().unwrap_or(source.verbose);
                    i = i.saturating_add(1);
                }
                _ => {
                    i = i.saturating_add(1);
                    let u = unaccented(c);
                    if u.is_empty() {
                        out.push_str("(?:)");
                        continue;
                    }
                    if !u.chars().eq([c]) {
                        if u.chars().nth(1).is_some() {
                            out.push_str("(?:");
                            out.push_str(&regex::escape(&u));
                            out.push(')');
                        } else {
                            out.push_str(&regex::escape(&u));
                        }
                        continue;
                    }
                }
            }
        }
        out.extend(source.chars.get(start..i).unwrap_or_default());
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
mod tests {
    use super::*;
    use crate::{Document, OpenOptions, Rect, TextBlock, TextLine, TextOptions};

    /// A page with one block per element of `blocks`, one line per string.
    fn page(blocks: &[Vec<String>]) -> TextPage {
        let line = |s: &String| TextLine {
            bbox: Rect::new(0.0, 0.0, 0.0, 0.0),
            dir: (1.0, 0.0),
            vertical: false,
            chars: s
                .chars()
                .map(|c| TextChar {
                    c,
                    quad: [(0.0, 0.0); 4],
                    origin: (0.0, 0.0),
                    size: 10.0,
                    font: 0,
                    colour: 0,
                    synthetic: false,
                })
                .collect(),
        };
        TextPage {
            blocks: blocks
                .iter()
                .map(|b| TextBlock {
                    bbox: Rect::new(0.0, 0.0, 0.0, 0.0),
                    lines: b.iter().map(line).collect(),
                })
                .collect(),
            ..TextPage::default()
        }
    }

    fn joined(t: &TextPage) -> String {
        let (text, at) = t.dehyphenated();
        assert_eq!(text.len(), at.len());
        text.into_iter().collect()
    }

    #[test]
    fn dehyphenation_is_that_of_plain_text_on_random_lines() {
        const PIECES: [&str; 16] = [
            "a", "b", "A", "1", "é", "-", "\u{AD}", "\u{2010}", " ", "  ", "/", "@", ":", "ß", "Я",
            "я",
        ];
        let mut seed = 1u64;
        let mut pick = |n: usize| {
            seed = seed * 48271 % 2_147_483_647;
            (seed % n as u64) as usize
        };
        for _ in 0..20_000 {
            let blocks: Vec<Vec<String>> = (0..1 + pick(3))
                .map(|_| {
                    (0..1 + pick(4))
                        .map(|_| (0..pick(7)).map(|_| PIECES[pick(PIECES.len())]).collect())
                        .collect()
                })
                .collect();
            let t = page(&blocks);
            assert_eq!(joined(&t), t.text_dehyphenated(), "{blocks:?}");
        }
    }

    #[test]
    fn dehyphenation_is_that_of_plain_text_on_the_corpus() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/corpus/generated");
        let mut pages = 0;
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "pdf") {
                continue;
            }
            let data = std::fs::read(&path).unwrap();
            let Ok(doc) = Document::open(data, OpenOptions::default()) else {
                continue;
            };
            let Ok(count) = doc.page_tree().map(|t| t.pages.len()) else {
                continue;
            };
            for i in 0..count {
                let Ok(t) = doc.page_text(i, &TextOptions::default()) else {
                    continue;
                };
                assert_eq!(joined(&t), t.text_dehyphenated(), "{path:?} page {i}");
                pages += 1;
            }
        }
        assert!(pages > 15, "{pages}");
    }

    #[test]
    fn a_source_loses_its_accents_and_keeps_its_meaning() {
        for (from, to) in [
            ("café", "cafe"),
            ("cafe\u{301}?", "cafe(?:)?"),
            ("[\u{301}é]+", "[\u{301}e]+"),
            (
                r"é\u00e9\x{e9}\U000000e9\xe9é",
                r"e\u00e9\x{e9}\U000000e9\xe9e",
            ),
            (r"\p{Greek}\pLά", r"\p{Greek}\pLα"),
            ("[é-ë]", "[eé-ë]"),
            ("[^é-ë]x", "[^eé-ë]x"),
            (r"[\x41-é]", r"[\x41-é]"),
            (r"[é-\x{ff}]", r"[é-\x{ff}]"),
            ("é-ë", "e-e"),
            ("[]é-]", "[]e-]"),
            ("[-é]", "[-e]"),
            ("[a[é-ë]&&[^ë]]", "[a[eé-ë]&&[^e]]"),
            ("[é--ë]", "[e--e]"),
            ("[é~~ë]", "[e~~e]"),
            ("[[:alpha:]é]", "[[:alpha:]e]"),
            ("(?P<né>é)(?<à>à)", "(?P<né>e)(?<à>a)"),
            ("(?x) é # [é\n[ é - ë ] é", "(?x) e # [é\n[ eé - ë ] e"),
            ("(?x:#é\n)#é", "(?x:#é\n)#e"),
            ("((?x))#é", "((?x))#e"),
            ("(?x)(?-x)#é", "(?x)(?-x)#e"),
            ("≠=", "≠="),
            (r"\é[", r"\é["),
            ("é\\", "e\\"),
            ("[é", "[e"),
        ] {
            assert_eq!(unaccented_source(from), to, "{from:?}");
        }
    }

    #[test]
    fn any_source_is_rewritten_without_panicking() {
        const PIECES: [&str; 20] = [
            "[", "]", "^", "-", "&", "~", "\\", "(", ")", "?", "x", "#", "é", " ", "\n", ":", "{",
            "}", "P", "<",
        ];
        let mut seed = 7u64;
        let mut pick = |n: usize| {
            seed = seed * 48271 % 2_147_483_647;
            (seed % n as u64) as usize
        };
        for _ in 0..30_000 {
            let source: String = (0..pick(14)).map(|_| PIECES[pick(PIECES.len())]).collect();
            let rewritten = unaccented_source(&source);
            // One that compiles still does.
            if Regex::new(&source).is_ok() {
                assert!(Regex::new(&rewritten).is_ok(), "{source:?} {rewritten:?}");
            }
        }
    }
}
