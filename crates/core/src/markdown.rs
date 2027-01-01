//! A page as GitHub Flavored Markdown (D296): [`Document::page_markdown`],
//! with the same results as the JavaScript binding's `pageMarkdown` (D281),
//! whose `markdown.js` this follows function by function.
//!
//! The text of a PDF is untrusted: it is escaped so that it can't add
//! markup, and only web and mail links become links.

use std::collections::HashMap;

use crate::document::Document;
use crate::error::Result;
use crate::links::Link;
use crate::outline::OutlineTarget;
use crate::pagetree::PageInfo;
use crate::tables::{
    Char, Found, Glyph, is_word, js_round, js_space, matches, matches_char, page_chars, rounded,
    utf16_len,
};
use crate::text::{TextOptions, TextPage};

/// What [`Document::page_markdown`] does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarkdownOptions {
    /// As [`TextOptions::dedupe`]. Default true.
    pub dedupe: bool,
    /// As [`TextOptions::ligatures`]. Default false.
    pub ligatures: bool,
    /// As [`TextOptions::reading_order`]. Default true.
    pub reading_order: bool,
    /// As [`crate::tables::TableOptions::borderless`]. Default false.
    pub borderless: bool,
    /// Write tables as tables; false leaves their text as paragraphs.
    /// Default true.
    pub tables: bool,
}

impl Default for MarkdownOptions {
    fn default() -> Self {
        MarkdownOptions {
            dedupe: true,
            ligatures: false,
            reading_order: true,
            borderless: false,
            tables: true,
        }
    }
}

const BOLD: u8 = 1;
const ITALIC: u8 = 2;
const MONO: u8 = 4;
/// A heading is this much larger than the body text.
const LARGER: f64 = 1.15;

mod patterns {
    use crate::tables::pattern;

    pattern!(
        UNSPACED,
        r"[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\x{3000}-\x{303f}\x{ff00}-\x{ff60}]"
    );
    pattern!(PUNCT, r"[\p{P}\p{S}]");
    pattern!(STARTS, "^[\\p{Lu}\\p{Lt}\\p{N}\"\u{201c}(]");
    // A line of a table of contents: a dot leader and a page number at its
    // end.
    pattern!(
        LEADER,
        "(\\.{4}|(\\. ){2}\\.|\u{2026}\u{2026}) {0,9}([0-9]{1,4}|[ivxl]{1,7})$"
    );
}

// ---- Links ----

/// A web or mail link in displayed-page coordinates.
struct LinkBox {
    bounds: [f64; 4],
    href: usize,
}

/// The links' boxes, and each address once.
#[derive(Default)]
struct Links {
    boxes: Vec<LinkBox>,
    hrefs: Vec<String>,
}

/// JavaScript's `Math.min`: a NaN stays.
fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || a < b { a } else { b }
}

/// JavaScript's `Math.max`: a NaN stays.
fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || a > b { a } else { b }
}

pub(crate) fn web_or_mail(uri: &str) -> bool {
    ["http:", "https:", "mailto:"].iter().any(|scheme| {
        uri.get(..scheme.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(scheme))
    })
}

/// A rectangle of page space, such as a link's, in displayed-page
/// coordinates.
#[allow(clippy::arithmetic_side_effects)] // f64 only
pub fn displayed_rect(rect: [f64; 4], info: &PageInfo) -> [f64; 4] {
    let [cx0, cy0, cx1, cy1] = [
        info.crop_box.x0,
        info.crop_box.y0,
        info.crop_box.x1,
        info.crop_box.y1,
    ];
    let u = info.user_unit;
    let point = |x: f64, y: f64| match info.rotate {
        90 => ((y - cy0) * u, (x - cx0) * u),
        180 => ((cx1 - x) * u, (y - cy0) * u),
        270 => ((cy1 - y) * u, (cx1 - x) * u),
        _ => ((x - cx0) * u, (cy1 - y) * u),
    };
    let [x0, y0, x1, y1] = rect;
    let (ax, ay) = point(x0, y0);
    let (bx, by) = point(x1, y1);
    [
        js_min(ax, bx),
        js_min(ay, by),
        js_max(ax, bx),
        js_max(ay, by),
    ]
}

/// The web and mail links of a page in displayed-page coordinates.
fn link_boxes(links: &[Link], info: &PageInfo) -> Links {
    let mut out = Links::default();
    let mut known: HashMap<&str, usize> = HashMap::new();
    for link in links {
        if out.boxes.len() >= 1000 {
            break;
        }
        let OutlineTarget::Uri(uri) = &link.target else {
            continue;
        };
        if utf16_len(uri) > 4000 || !web_or_mail(uri) {
            continue;
        }
        let href = *known.entry(uri).or_insert_with(|| {
            out.hrefs.push(uri.clone());
            out.hrefs.len().saturating_sub(1)
        });
        out.boxes.push(LinkBox {
            bounds: displayed_rect(link.rect, info),
            href,
        });
    }
    out
}

const BAND: f64 = 16.0;

/// Finds the link over a character's centre. Links are looked up by bands of
/// the page's height; one over more than 64 bands is kept in a short list of
/// its own, so a huge page costs no more than a small one.
struct Finder<'a> {
    boxes: &'a [LinkBox],
    bands: HashMap<u64, Vec<usize>>,
    tall: Vec<usize>,
}

impl<'a> Finder<'a> {
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    fn new(boxes: &'a [LinkBox], height: f64) -> Finder<'a> {
        let mut bands: HashMap<u64, Vec<usize>> = HashMap::new();
        let mut tall = Vec::new();
        for (i, link) in boxes.iter().enumerate() {
            let first = (js_max(link.bounds[1], 0.0) / BAND).floor();
            let last = (js_min(link.bounds[3], height) / BAND).floor();
            if last < first {
                continue;
            }
            let mut n = last - first;
            // Over 64 bands, or not a number.
            if !matches!(n.partial_cmp(&64.0), Some(std::cmp::Ordering::Less)) {
                if tall.len() < 100 {
                    tall.push(i);
                }
                continue;
            }
            // Counted, so that a number too large to step by one still ends.
            let mut b = first;
            while n >= 0.0 {
                let list = bands.entry((b + 0.0).to_bits()).or_default();
                if list.len() < 100 {
                    list.push(i);
                }
                b += 1.0;
                n -= 1.0;
            }
        }
        Finder { boxes, bands, tall }
    }

    #[allow(clippy::arithmetic_side_effects)] // f64 only
    fn find(&self, c: &Char) -> Option<usize> {
        let over = |&&i: &&usize| {
            self.boxes.get(i).is_some_and(|l| {
                let [x0, y0, x1, y1] = l.bounds;
                c.x >= x0 && c.x <= x1 && c.y >= y0 && c.y <= y1
            })
        };
        let band = ((c.y / BAND).floor() + 0.0).to_bits();
        self.bands
            .get(&band)
            .and_then(|list| list.iter().find(over))
            .or_else(|| self.tall.iter().find(over))
            .and_then(|&i| self.boxes.get(i))
            .map(|l| l.href)
    }
}

/// A link destination that can't end or break out of `(…)`.
fn destination(uri: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(uri.len());
    for c in uri.chars() {
        let unsafe_char = c <= '\u{20}'
            || matches!(c, '\u{7f}'..='\u{9f}' | '\u{2028}' | '\u{2029}')
            || "()<>[]{}\"'`\\|^".contains(c)
            || js_space(c);
        if unsafe_char {
            for b in c.encode_utf8(&mut [0; 4]).bytes() {
                let _ = write!(out, "%{b:02X}");
            }
        } else {
            out.push(c);
        }
    }
    // "&name;" would be read as an entity.
    let mut escaped = String::with_capacity(out.len());
    for (i, c) in out.char_indices() {
        if c == '&' {
            let rest = out.get(i.saturating_add(1)..).unwrap_or_default();
            let rest = rest.strip_prefix('#').unwrap_or(rest);
            let name = rest
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count();
            if name > 0 && rest.as_bytes().get(name) == Some(&b';') {
                escaped.push('\\');
            }
        }
        escaped.push(c);
    }
    escaped
}

// ---- Inline text ----

/// A character, or a code span's text, with one style bit set and link.
#[derive(Debug, Clone)]
struct Atom {
    c: char,
    /// The text of a code span; `c` is then unused.
    code: Option<String>,
    f: u8,
    href: Option<usize>,
}

impl Atom {
    fn is_space(&self) -> bool {
        self.code.is_none() && self.c == ' '
    }
}

/// Characters as atoms.
fn atoms_of(page: &[Char], line: &[Glyph], find: &Finder) -> Vec<Atom> {
    line.iter()
        .filter_map(|g| {
            let ch = page.get(g.at)?;
            let c = g.c(page);
            let space = g.space(page) || matches!(c, '\0'..='\u{1f}' | '\u{7f}'..='\u{9f}');
            let style = |on: bool, bit: u8| if on { bit } else { 0 };
            Some(Atom {
                c: if space { ' ' } else { c },
                code: None,
                f: style(ch.bold, BOLD) | style(ch.italic, ITALIC) | style(ch.mono, MONO),
                href: find.find(ch),
            })
        })
        .collect()
}

/// Chinese and Japanese, which are written without spaces.
fn unspaced(c: char) -> bool {
    c >= '\u{2e80}' && matches_char(&patterns::UNSPACED, c)
}

/// Lowercase as D106 counts it.
fn lowercase(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_lowercase()
    } else {
        u32::from(c) < 0x2000 && c.to_lowercase().eq(std::iter::once(c))
    }
}

/// What goes between two lines of one paragraph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Joint {
    /// The line ends in a word's hyphen: take it away and join (D106).
    Dehyphenate,
    /// Chinese and Japanese go on with nothing between.
    Nothing,
    Space,
}

/// How a line that begins with `next` joins the line before, whose characters
/// `back` gives from its last one, without trailing spaces. `None` if that
/// line is empty.
pub(crate) fn joint(back: impl Iterator<Item = char>, next: char) -> Option<Joint> {
    let mut back = back;
    let last = back.next()?;
    let before = back.next();
    if last == '\u{ad}' {
        return Some(Joint::Dehyphenate);
    }
    let lettered = before.is_some_and(|c| c.is_ascii_alphabetic() || !c.is_ascii());
    if (last == '-' || last == '\u{2010}') && lettered && lowercase(next) {
        // A hyphen in a URL or a path stays.
        let mut word = before.into_iter().chain(back.take(198));
        if word
            .find(|&c| c == ' ' || matches!(c, '/' | '@' | ':'))
            .is_none_or(|c| c == ' ')
        {
            return Some(Joint::Dehyphenate);
        }
    }
    Some(if unspaced(last) && unspaced(next) {
        Joint::Nothing
    } else {
        Joint::Space
    })
}

/// Append the next line's atoms to `out`, joining a word broken across the
/// two by a hyphen (D106).
fn join_line(out: &mut Vec<Atom>, next: Vec<Atom>) {
    let from = next.iter().take_while(|a| a.is_space()).count();
    let Some(first) = next.get(from) else {
        return;
    };
    let (first_c, first_f, first_href) = (first.c, first.f, first.href);
    while out.last().is_some_and(Atom::is_space) {
        out.pop();
    }
    let back = out
        .iter()
        .rev()
        .map(|a| if a.is_space() { ' ' } else { a.c });
    let Some(how) = joint(back, first_c) else {
        out.extend(next.into_iter().skip(from));
        return;
    };
    match how {
        Joint::Dehyphenate => {
            out.pop();
        }
        Joint::Nothing => {}
        Joint::Space => {
            let (last_f, last_href) = out.last().map_or((0, None), |a| (a.f, a.href));
            out.push(Atom {
                c: ' ',
                code: None,
                f: last_f & first_f,
                href: if last_href == first_href {
                    first_href
                } else {
                    None
                },
            });
        }
    }
    out.extend(next.into_iter().skip(from));
}

/// `[\p{P}\p{S}]`.
fn punctuation(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_punctuation()
    } else {
        matches_char(&patterns::PUNCT, c)
    }
}

/// Punctuation next to a marker: not "~", which some parsers count a letter.
fn beside(c: char) -> bool {
    c != '~' && punctuation(c)
}

/// A space takes only the styles both its neighbours have.
fn style_spaces(out: &mut [Atom]) {
    for i in 1..out.len().saturating_sub(1) {
        if let Some([before, space, after]) = out.get_mut(i.saturating_sub(1)..i.saturating_add(2))
            && space.is_space()
        {
            space.f = before.f & after.f;
            space.href = if before.href == after.href {
                before.href
            } else {
                None
            };
        }
    }
}

/// Ready atoms for markers: trimmed, one space between words, a space
/// styled only as both its neighbours are, a run of monospaced atoms as one
/// `code` atom, and no bold or italic edge between a letter and punctuation,
/// where Markdown would not read the marker.
fn tidy(atoms: &[Atom], drop: u8, cell: bool) -> Vec<Atom> {
    let mut out: Vec<Atom> = Vec::with_capacity(atoms.len());
    for a in atoms {
        if a.is_space() && out.last().is_none_or(Atom::is_space) {
            continue;
        }
        out.push(Atom {
            f: a.f & !drop,
            ..a.clone()
        });
    }
    if out.last().is_some_and(Atom::is_space) {
        out.pop();
    }
    style_spaces(&mut out);
    let mut out = code_spans(out, cell);
    for bit in [BOLD, ITALIC] {
        let unstyle = |out: &mut [Atom], i: usize, j: Option<usize>| {
            let (Some(a), Some(b)) = (out.get(i), j.and_then(|j| out.get(j))) else {
                return;
            };
            // Punctuation as a marker sees it: also a code span or a link's
            // bracket.
            let punct = |a: &Atom, b: &Atom, test: fn(char) -> bool| {
                a.code.is_some() || test(a.c) || (a.href.is_some() && a.href != b.href)
            };
            if a.f & bit != 0
                && b.f & bit == 0
                && !b.is_space()
                && punct(a, b, punctuation)
                && !punct(b, a, beside)
                && let Some(a) = out.get_mut(i)
            {
                a.f &= !bit;
            }
        };
        for i in 0..out.len() {
            unstyle(&mut out, i, i.checked_sub(1));
        }
        for i in (0..out.len()).rev() {
            unstyle(&mut out, i, i.checked_add(1));
        }
    }
    style_spaces(&mut out);
    out
}

/// Each run of monospaced atoms under one link as one atom, for a code span,
/// with the styles they all share: two code spans can't touch.
fn code_spans(atoms: Vec<Atom>, cell: bool) -> Vec<Atom> {
    let mut out = Vec::with_capacity(atoms.len());
    let mut i = 0;
    while let Some(a) = atoms.get(i) {
        if a.f & MONO == 0 || a.is_space() {
            out.push(a.clone());
            i = i.saturating_add(1);
            continue;
        }
        let mut j = i.saturating_add(1);
        while atoms
            .get(j)
            .is_some_and(|b| b.f & MONO != 0 && b.href == a.href)
        {
            j = j.saturating_add(1);
        }
        while atoms.get(j.saturating_sub(1)).is_some_and(Atom::is_space) {
            j = j.saturating_sub(1);
        }
        let run = atoms.get(i..j).unwrap_or_default();
        let code: String = run.iter().map(|x| x.c).collect();
        // Code with a "|" in a table (which splits its cells before it reads
        // code spans), or with a "]" in a link (which at the start of a line
        // can read as a reference definition), is written as text.
        if (cell && code.contains('|')) || (a.href.is_some() && code.contains(']')) {
            out.extend(run.iter().map(|x| Atom {
                f: x.f & !MONO,
                ..x.clone()
            }));
        } else {
            out.push(Atom {
                c: '\0',
                f: run.iter().fold(a.f, |f, x| f & x.f),
                href: a.href,
                code: Some(code),
            });
        }
        i = j.max(i.saturating_add(1));
    }
    out
}

/// Whether `rest`, after a "&", ends an entity: `name;`, `#1;` or `#x1;`.
fn entity(rest: &str) -> bool {
    let b = rest.as_bytes();
    let run = |from: usize, max: usize, test: fn(&u8) -> bool| {
        let n = b
            .get(from..)
            .unwrap_or_default()
            .iter()
            .take(max.saturating_add(1))
            .take_while(|c| test(c))
            .count();
        (1..=max).contains(&n) && b.get(from.saturating_add(n)) == Some(&b';')
    };
    match (b.first(), b.get(1)) {
        (Some(b'#'), Some(b'x' | b'X')) => run(2, 6, u8::is_ascii_hexdigit),
        (Some(b'#'), _) => run(1, 8, u8::is_ascii_digit),
        (Some(c), _) if c.is_ascii_alphabetic() => run(1, 31, u8::is_ascii_alphanumeric),
        _ => false,
    }
}

/// Whether `rest`, after a "<", would start a tag or a mail address.
fn tag(rest: &str) -> bool {
    if rest.starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?')) {
        return true;
    }
    let mut units = 0usize;
    for c in rest.chars() {
        if c == '@' {
            return units > 0;
        }
        units = units.saturating_add(c.len_utf16());
        if js_space(c) || c == '<' || c == '>' || units > 100 {
            break;
        }
    }
    false
}

/// Whether two or more `~` could strike text through.
fn tildes_in(text: impl Iterator<Item = char>) -> bool {
    text.filter(|&c| c == '~').take(2).count() == 2
}

/// For each atom, the last atom of the run from it for which `same` holds.
fn reach(list: &[Atom], same: impl Fn(&Atom, &Atom) -> bool) -> Vec<usize> {
    let mut out = vec![0; list.len()];
    let mut end = list.len().saturating_sub(1);
    for (i, a) in list.iter().enumerate().rev() {
        if !list.get(i.saturating_add(1)).is_some_and(|b| same(a, b)) {
            end = i;
        }
        if let Some(o) = out.get_mut(i) {
            *o = end;
        }
    }
    out
}

/// A marker to open, or one that is open: "**", "*", "_" or a link.
#[derive(Debug, Clone)]
struct Marker {
    href: Option<usize>,
    /// 0 for a link.
    bit: u8,
    mark: &'static str,
    /// The last atom it covers.
    end: usize,
    /// The `*`s in the run it was opened in; 0 for none.
    run: usize,
}

/// What stands before a marker, as it sees it.
#[derive(PartialEq)]
enum Before {
    Space,
    Punct,
    Word,
}

struct Inline<'a> {
    hrefs: &'a [String],
    /// Characters to leave unstyled.
    drop: u8,
    /// The result begins a line or list item.
    line_start: bool,
    cell: bool,
    /// Whether a `~` here needs escaping, when the atoms are only part of a
    /// cell.
    tildes: Option<bool>,
}

fn code_span(c: &str, out: &mut String) {
    let longest = backticks(c, 0);
    let fence = "`".repeat(longest.saturating_add(1));
    let pad = if c.starts_with('`') || c.ends_with('`') {
        " "
    } else {
        ""
    };
    for part in [&fence, pad, c, pad, &fence] {
        out.push_str(part);
    }
}

/// The longest run of backticks in `s`, at least `least`.
fn backticks(s: &str, least: usize) -> usize {
    s.split(|c| c != '`').map(str::len).fold(least, usize::max)
}

impl Inline<'_> {
    /// Markdown for atoms: links, code spans, bold and italic, with
    /// characters escaped where Markdown would act on them.
    fn write(&self, atoms: &[Atom]) -> String {
        let list = tidy(atoms, self.drop, self.cell);
        // The atoms' text in one string, to look around in.
        let mut text = String::with_capacity(list.len());
        let mut offsets = Vec::with_capacity(list.len());
        for a in &list {
            offsets.push(text.len());
            match &a.code {
                Some(code) => text.push_str(code),
                None => text.push(a.c),
            }
        }
        let tildes = self.tildes.unwrap_or_else(|| tildes_in(text.chars()));
        // The "." or ")" that would make the line a numbered item.
        let numbered = self
            .line_start
            .then(|| {
                let b = text.as_bytes();
                let n = b.iter().take_while(|c| c.is_ascii_digit()).take(10).count();
                let item = (1..=9).contains(&n)
                    && matches!(b.get(n), Some(b'.' | b')'))
                    && matches!(b.get(n.saturating_add(1)), None | Some(b' '));
                item.then_some(n)
            })
            .flatten();

        // Atom `i` as text; `marked`: a marker stands right before it.
        let escape = |i: usize, marked: bool, out: &mut String| {
            let Some(atom) = list.get(i) else { return };
            let (c, f, href) = (atom.c, atom.f, atom.href);
            let at = offsets.get(i).copied().unwrap_or(0);
            let rest = text
                .get(at.saturating_add(c.len_utf8())..)
                .unwrap_or_default();
            let after = rest.chars().next();
            let first = self.line_start && i == 0;
            // Whether atom `j` is on the same side of every marker as this one.
            let same = |j: Option<usize>| {
                j.and_then(|j| list.get(j))
                    .filter(|b| b.code.is_none() && b.f == f && b.href == href)
            };
            let spaced = |j: Option<usize>| {
                if j.and_then(|j| list.get(j)).is_some() {
                    same(j).is_some_and(|b| b.c == ' ')
                } else {
                    f == 0 && href.is_none()
                }
            };
            let word = |j: Option<usize>| same(j).is_some_and(|b| is_word(b.c));
            let (prev, next) = (i.checked_sub(1), i.checked_add(1));
            let next_link = || {
                next.and_then(|j| list.get(j))
                    .is_some_and(|b| b.href.is_some())
            };
            let yes = match c {
                '\\' | '`' => true,
                '*' => first || marked || !(spaced(prev) && spaced(next)),
                '_' => first || marked || !(word(prev) && word(next)),
                '[' => first || href.is_some(),
                ']' => href.is_some() || matches!(after, Some('(' | '[' | ':')),
                '<' => tag(rest),
                '&' => entity(rest),
                '~' => tildes || first,
                '|' => self.cell,
                '>' | '#' => first,
                '+' | '-' => {
                    first && (matches!(after, None | Some(' ')) || (c == '-' && after == Some('-')))
                }
                '!' => next_link() && href.is_none(),
                '.' | ')' => Some(at) == numbered,
                _ => false,
            };
            if yes {
                out.push('\\');
            }
            out.push(c);
        };

        // How far each link and style goes, so the longest is opened first.
        let links = reach(&list, |a, b| a.href == b.href);
        let marks = [(BOLD, "**"), (ITALIC, "*")]
            .map(|(bit, mark)| (bit, mark, reach(&list, |a, b| a.f & b.f & bit != 0)));

        let mut out = String::new();
        let mut open: Vec<Marker> = Vec::new();
        // Closes the markers from `n`; returns the `*`s the next marker would
        // touch.
        let close_from = |n: usize, open: &mut Vec<Marker>, out: &mut String| -> usize {
            // A marker must not follow a space.
            let space = out.ends_with(' ');
            if space {
                out.pop();
            }
            let mut stars = 0usize;
            while open.len() > n {
                let Some(m) = open.pop() else { break };
                match m.href {
                    Some(h) => {
                        out.push_str("](");
                        out.push_str(&destination(
                            self.hrefs.get(h).map(String::as_str).unwrap_or_default(),
                        ));
                        out.push(')');
                        stars = 0;
                    }
                    None => {
                        out.push_str(m.mark);
                        stars = if m.mark.starts_with('*') {
                            stars.saturating_add(m.mark.len())
                        } else {
                            0
                        };
                    }
                }
            }
            if !space {
                return stars;
            }
            out.push(' ');
            0
        };
        for (i, a) in list.iter().enumerate() {
            let stale = open.iter().position(|m| match m.href {
                None => a.f & m.bit == 0,
                Some(h) => a.href != Some(h),
            });
            let mut stars = stale.map_or(0, |n| close_from(n, &mut open, &mut out));
            let mut marked = stars > 0;
            if !a.is_space() {
                let mut next: Vec<Marker> = Vec::new();
                if a.href.is_some() && !open.iter().any(|m| m.href == a.href) {
                    next.push(Marker {
                        href: a.href,
                        bit: 0,
                        mark: "",
                        end: links.get(i).copied().unwrap_or(i),
                        run: 0,
                    });
                }
                for (bit, mark, ends) in &marks {
                    if a.f & bit != 0 && !open.iter().any(|m| m.bit == *bit) {
                        next.push(Marker {
                            href: None,
                            bit: *bit,
                            mark,
                            end: ends.get(i).copied().unwrap_or(i),
                            run: 0,
                        });
                    }
                }
                let b = i.checked_sub(1).and_then(|j| list.get(j));
                let mut prev = match b {
                    Some(b) if !b.is_space() => {
                        if b.code.is_some() || beside(b.c) {
                            Before::Punct
                        } else {
                            Before::Word
                        }
                    }
                    _ => Before::Space,
                };
                // The styles opened here, as places in `open`.
                let mut opened: Vec<usize> = Vec::new();
                // The stable sort keeps a link outside styles that end where
                // it does.
                next.sort_by_key(|m| std::cmp::Reverse(m.end));
                for mut m in next.clone() {
                    if m.href.is_some() {
                        out.push('[');
                        open.push(m);
                        prev = Before::Punct;
                        stars = 0;
                        opened.clear();
                        marked = false;
                        continue;
                    }
                    // A style is left out here where no marker would be read:
                    // one it is inside ends first with no space there; or it
                    // stands between a letter and punctuation; or, where it
                    // could also close, its length and that of an open one's
                    // run don't add to a multiple of 3 ("*a**b**c*" reads).
                    let punct = a.code.is_some()
                        || punctuation(a.c)
                        || next.iter().any(|n| n.href.is_some() && n.end < m.end);
                    let inside = open.iter().any(|o| {
                        o.bit != 0
                            && o.end < m.end
                            && !list
                                .get(o.end.saturating_add(1))
                                .is_some_and(Atom::is_space)
                    });
                    if inside || (prev == Before::Word && punct) {
                        continue;
                    }
                    let either = prev == Before::Word || (prev == Before::Punct && punct);
                    if either
                        && open.iter().enumerate().any(|(k, o)| {
                            o.run != 0
                                && !opened.contains(&k)
                                && !o.run.saturating_add(m.mark.len()).is_multiple_of(3)
                        })
                    {
                        continue;
                    }
                    // Italic inside bold that opens with it is "**_a_ b**"
                    // where "_" can be read: not every parser takes
                    // "***a* b**".
                    let word =
                        |x: Option<&Atom>| x.is_some_and(|x| x.code.is_none() && is_word(x.c));
                    let outer_end = opened.first().and_then(|&k| open.get(k)).map(|o| o.end);
                    if m.bit == ITALIC
                        && outer_end.is_some_and(|end| m.end < end)
                        && !word(b)
                        && !word(list.get(m.end.saturating_add(1)))
                    {
                        m.mark = "_";
                    }
                    let mark = m.mark;
                    out.push_str(mark);
                    open.push(m);
                    marked = true;
                    if mark == "_" {
                        continue;
                    }
                    opened.push(open.len().saturating_sub(1));
                    stars = stars.saturating_add(mark.len());
                    for &k in &opened {
                        if let Some(o) = open.get_mut(k) {
                            o.run = stars;
                        }
                    }
                }
            }
            match &a.code {
                Some(code) => code_span(code, &mut out),
                None => escape(i, marked, &mut out),
            }
        }
        close_from(0, &mut open, &mut out);
        out
    }
}

// ---- Lines ----

/// A line of characters outside tables: its place, size and style.
struct Line {
    glyphs: Vec<Glyph>,
    block: usize,
    size: f64,
    x0: f64,
    x1: f64,
    base: f64,
    mono: bool,
    bold: bool,
    flat: bool,
    text: String,
    /// The size, if it is a heading.
    heading: Option<f64>,
    /// The first line of its heading.
    head: bool,
}

enum Item {
    Line(Line),
    Table(usize),
}

impl Item {
    fn line(&self) -> Option<&Line> {
        match self {
            Item::Line(l) => Some(l),
            Item::Table(_) => None,
        }
    }
}

/// The size with the most characters, the first of those that tie.
fn common_size<'a>(chars: impl Iterator<Item = &'a Char>) -> Option<f64> {
    let mut sizes: Vec<(f64, usize)> = Vec::new();
    let mut place: HashMap<u64, usize> = HashMap::new();
    for c in chars.filter(|c| !c.space) {
        let size = js_round(c.size * 2.0) / 2.0 + 0.0;
        let at = *place.entry(size.to_bits()).or_insert_with(|| {
            sizes.push((size, 0));
            sizes.len().saturating_sub(1)
        });
        if let Some(s) = sizes.get_mut(at) {
            s.1 = s.1.saturating_add(1);
        }
    }
    let mut best: Option<(f64, usize)> = None;
    for s in sizes {
        if best.is_none_or(|b| s.1 > b.1) {
            best = Some(s);
        }
    }
    best.map(|b| b.0)
}

fn describe(page: &[Char], run: &[usize], block: usize) -> Option<Line> {
    let ink = || run.iter().filter_map(|&i| page.get(i)).filter(|c| !c.space);
    let base = ink().next()?.base;
    let text: String = run
        .iter()
        .filter_map(|&i| page.get(i))
        .map(|c| c.c)
        .collect();
    Some(Line {
        glyphs: run.iter().map(|&at| Glyph { at, gap: false }).collect(),
        block,
        size: common_size(ink())?,
        x0: ink().fold(f64::INFINITY, |a, c| a.min(c.x0)),
        x1: ink().fold(f64::NEG_INFINITY, |a, c| a.max(c.x1)),
        base,
        mono: ink().all(|c| c.mono),
        bold: ink().all(|c| c.bold),
        flat: ink().all(|c| c.flat),
        text: text.trim_matches(js_space).to_owned(),
        heading: None,
        head: false,
    })
}

/// The lines and tables of the page, a table where its first character was.
fn items_of(text: &TextPage, page: &[Char], tables: usize) -> Vec<Item> {
    let block_of: Vec<usize> = text
        .blocks
        .iter()
        .enumerate()
        .flat_map(|(i, b)| std::iter::repeat_n(i, b.lines.len()))
        .collect();
    let mut items = Vec::new();
    let mut placed = vec![false; tables];
    let mut run: Vec<usize> = Vec::new();
    let mut run_line = 0;
    let flush = |items: &mut Vec<Item>, run: &mut Vec<usize>, line: usize| {
        let block = block_of.get(line).copied().unwrap_or(0);
        if let Some(l) = describe(page, run, block) {
            items.push(Item::Line(l));
        }
        run.clear();
    };
    for (i, c) in page.iter().enumerate() {
        if !run.is_empty() && run_line != c.line {
            flush(&mut items, &mut run, run_line);
        }
        match c.used {
            None => {
                if run.is_empty() {
                    run_line = c.line;
                }
                run.push(i);
            }
            Some(t) => {
                if let Some(seen) = placed.get_mut(t)
                    && !*seen
                {
                    *seen = true;
                    flush(&mut items, &mut run, run_line);
                    items.push(Item::Table(t));
                }
            }
        }
    }
    flush(&mut items, &mut run, run_line);
    items
}

/// The list marker a line starts with.
pub(crate) struct Mark {
    pub(crate) marker: String,
    pub(crate) ordered: bool,
    pub(crate) sure: bool,
    /// The number of characters it takes.
    pub(crate) at: usize,
}

fn dash(c: char) -> bool {
    "–—*+·-".contains(c)
}

fn bullet(marker: &str) -> bool {
    let mut chars = marker.chars();
    matches!((chars.next(), chars.next()), (Some(c), None)
        if dash(c) || "•◦▪▫‣●○■□➢➤❖∙\u{f0b7}\u{f0a7}\u{f0d8}".contains(c))
}

/// "1." "a)" "A)" "(12)" "(b)".
fn ordered(marker: &str) -> bool {
    let number = |s: &str| (1..=3).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    let letter = |s: &str| s.len() == 1 && s.bytes().all(|b| b.is_ascii_lowercase());
    if let Some(inner) = marker.strip_prefix('(').and_then(|m| m.strip_suffix(')')) {
        return number(inner) || letter(inner);
    }
    if let Some(body) = marker.strip_suffix(')')
        && body.len() == 1
        && body.bytes().all(|b| b.is_ascii_uppercase())
    {
        return true;
    }
    marker
        .strip_suffix(['.', ')'])
        .is_some_and(|body| number(body) || letter(body))
}

fn marker_of(page: &[Char], line: &Line) -> Option<Mark> {
    let glyphs = &line.glyphs;
    leading_marker(|i| glyphs.get(i).map(|g| (g.c(page), g.space(page))))
}

/// The list marker at the start of a line, whose character `i` and whether it
/// is a space `at(i)` gives.
pub(crate) fn leading_marker(at: impl Fn(usize) -> Option<(char, bool)>) -> Option<Mark> {
    let space = |i: usize| at(i).map(|c| c.1);
    let mut from = 0;
    while space(from) == Some(true) {
        from = from.saturating_add(1);
    }
    let mut end = from;
    while space(end) == Some(false) && end.saturating_sub(from) < 6 {
        end = end.saturating_add(1);
    }
    if space(end) != Some(true) {
        return None;
    }
    let marker: String = (from..end).filter_map(|i| at(i).map(|c| c.0)).collect();
    let bulleted = bullet(&marker);
    if !bulleted && !ordered(&marker) {
        return None;
    }
    let mut start = end;
    while space(start) == Some(true) {
        start = start.saturating_add(1);
    }
    // Nothing but the marker.
    space(start)?;
    // A dash or number can also start a wrapped line of prose.
    let sure = bulleted && !marker.chars().all(dash);
    Some(Mark {
        marker,
        ordered: !bulleted,
        sure,
        at: start,
    })
}

/// A level of the open list: the left edge and where its text starts.
struct Level {
    x: f64,
    width: usize,
    kind: Option<char>,
}

/// Whether a dash or number that follows unfinished text still starts an
/// item: it lines up with an item above or a marker below, or it begins a
/// list indented under one.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn listed(page: &[Char], line: &Line, mark: &Mark, next: Option<&Item>, list: &[Level]) -> bool {
    let level = |x: f64| (x - line.x0).abs() <= 0.5 * line.size;
    if list.iter().any(|l| level(l.x)) {
        return true;
    }
    if let Some(next) = next.and_then(Item::line)
        && level(next.x0)
        && marker_of(page, next).is_some_and(|m| m.ordered == mark.ordered)
    {
        return true;
    }
    let first = mark.marker.strip_prefix('(').unwrap_or(&mark.marker);
    list.last().is_some_and(|l| line.x0 > l.x + 0.5 * line.size)
        && matches!(first.as_bytes(), [b'1' | b'a' | b'A', b'.' | b')'])
}

/// Whether `line` was put on a new line on purpose: its first word had room
/// after the line above, and it doesn't go on in lowercase.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn broken(page: &[Char], prev: &Line, line: &Line, right: Option<f64>) -> bool {
    let ink = |g: &Glyph| !g.space(page);
    let Some(from) = line.glyphs.iter().position(ink) else {
        return false;
    };
    let word = line.glyphs.iter().skip(from).take_while(|g| ink(g)).count();
    let end = from.saturating_add(word).saturating_sub(1);
    let at = |i: usize| line.glyphs.get(i).and_then(|g| page.get(g.at));
    let (Some(first), Some(last), Some(right)) = (at(from), at(end), right) else {
        return false;
    };
    let reach = prev.x1 + 0.5 * line.size + (last.x1 - first.x0);
    could_have_fit(&prev.text, &line.text, reach, right)
}

/// Whether a line's first word, which would have ended at `reach` on the line
/// above (`prev`), had room before `right`, so that the line was begun on
/// purpose.
fn could_have_fit(prev: &str, text: &str, reach: f64, right: f64) -> bool {
    !prev.ends_with(['-', '\u{ad}', '\u{2010}'])
        && matches(&patterns::STARTS, text)
        && reach < right
}

/// A fenced code block, with indentation and gaps from the characters'
/// places.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn code_block(page: &[Char], lines: &[&Line]) -> String {
    let chars = |l: &&Line| {
        l.glyphs
            .iter()
            .filter(|g| !g.space(page))
            .filter_map(|g| page.get(g.at))
            .collect::<Vec<_>>()
    };
    let mut widths = Vec::new();
    let mut left = f64::INFINITY;
    for l in lines {
        left = left.min(l.x0);
        for c in chars(l) {
            if widths.len() < 1000 {
                widths.push(c.x1 - c.x0);
            }
        }
    }
    widths.sort_by(|a, b| crate::tables::order(*a, *b));
    let width = widths
        .get(widths.len() >> 1)
        .copied()
        .filter(|&w| w != 0.0 && !w.is_nan())
        .unwrap_or(1.0);
    let mut out: Vec<String> = Vec::new();
    let mut above: Option<&Line> = None;
    for line in lines {
        if let Some(above) = above {
            let blank = ((line.base - above.base) / (1.25 * line.size) - 0.5).floor();
            for i in [0.0, 1.0] {
                if i < blank {
                    out.push(String::new());
                }
            }
        }
        above = Some(line);
        let mut s = String::new();
        let mut units = 0usize;
        for c in chars(line) {
            let column = js_round((c.x0 - left) / width);
            if column > units as f64 {
                let pad = (column.min(400.0) as usize).saturating_sub(units);
                s.extend(std::iter::repeat_n(' ', pad));
                units = units.saturating_add(pad);
            }
            s.push(c.c);
            units = units.saturating_add(c.c.len_utf16());
        }
        out.push(s);
    }
    let longest = out.iter().fold(2, |n, line| backticks(line, n));
    let fence = "`".repeat(longest.saturating_add(1));
    format!("{fence}\n{}\n{fence}", out.join("\n"))
}

/// A GFM pipe table; the first row is its header.
fn pipe_table(page: &[Char], found: &Found, find: &Finder, hrefs: &[String]) -> String {
    let mut grid: Vec<Vec<String>> = found
        .table
        .rows
        .iter()
        .map(|r| vec![String::new(); r.len()])
        .collect();
    for (cell, lines) in found.table.cells.iter().zip(&found.lines) {
        // GFM reads a cell's lines as one, so their "~" are counted together.
        let tildes = tildes_in(lines.iter().flatten().map(|g| g.c(page)));
        let writer = Inline {
            hrefs,
            drop: if cell.row == 0 { BOLD } else { 0 },
            line_start: false,
            cell: true,
            tildes: Some(tildes),
        };
        let text = lines
            .iter()
            .map(|line| writer.write(&atoms_of(page, line, find)))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("<br>");
        if let Some(t) = grid.get_mut(cell.row).and_then(|r| r.get_mut(cell.column)) {
            *t = text;
        }
    }
    let row = |r: &[String]| format!("| {} |", r.join(" | "));
    let columns = grid.first().map_or(0, Vec::len);
    let mut out = vec![
        row(grid.first().map(Vec::as_slice).unwrap_or_default()),
        row(&vec!["---".to_owned(); columns]),
    ];
    out.extend(grid.iter().skip(1).map(|r| row(r)));
    out.join("\n")
}

/// The paragraph, list item, heading or code being gathered.
enum Kind {
    Paragraph,
    Item {
        prefix: String,
        apart: bool,
    },
    Heading(usize),
    /// The items that are its lines.
    Code(Vec<usize>),
}

struct Open {
    kind: Kind,
    atoms: Vec<Atom>,
    /// The item last added.
    last: usize,
}

/// A block of the output.
struct Part {
    md: String,
    item: bool,
    apart: bool,
}

/// What writing a page needs.
struct Writer<'a> {
    page: &'a [Char],
    hrefs: &'a [String],
    out: Vec<Part>,
    open: Option<Open>,
}

impl Writer<'_> {
    fn inline(&self, atoms: &[Atom], drop: u8, line_start: bool) -> String {
        Inline {
            hrefs: self.hrefs,
            drop,
            line_start,
            cell: false,
            tildes: None,
        }
        .write(atoms)
    }

    fn part(&mut self, md: String) {
        self.out.push(Part {
            md,
            item: false,
            apart: false,
        });
    }

    fn heading(&self, depth: usize, atoms: &[Atom]) -> String {
        let mut text = self.inline(atoms, BOLD, false);
        // "#"s at the end of a heading would be read as closing it.
        let kept = text.trim_end_matches('#');
        if kept.len() < text.len() && (kept.is_empty() || kept.ends_with(' ')) {
            text.insert(kept.len(), '\\');
        }
        format!("{} {text}", "#".repeat(depth))
    }

    fn close(&mut self, items: &[Item]) {
        let Some(open) = self.open.take() else { return };
        match open.kind {
            Kind::Code(lines) => {
                let lines: Vec<&Line> = lines
                    .iter()
                    .filter_map(|&i| items.get(i).and_then(Item::line))
                    .collect();
                let md = code_block(self.page, &lines);
                self.part(md);
            }
            Kind::Heading(level) => {
                let md = self.heading(level, &open.atoms);
                self.part(md);
            }
            Kind::Item { mut prefix, apart } => {
                prefix.push_str(&self.inline(&open.atoms, 0, true));
                self.out.push(Part {
                    md: prefix,
                    item: true,
                    apart,
                });
            }
            Kind::Paragraph => {
                let md = self.inline(&open.atoms, 0, true);
                self.part(md);
            }
        }
    }
}

/// Markdown for a page: its text, its characters and tables, and its links.
#[allow(clippy::arithmetic_side_effects)] // f64 only, but for counts below 8
fn write_markdown(text: &TextPage, page: &[Char], found: &[Found], links: &Links) -> String {
    let find = Finder::new(&links.boxes, rounded(text.height));
    let mut items = items_of(text, page, found.len());
    let body = common_size(page.iter().filter(|c| c.used.is_none())).unwrap_or(0.0);

    // Headings by size: short runs of larger lines in one block.
    let mut i = 0;
    while i < items.len() {
        let mut j = i + 1;
        let first = items
            .get(i)
            .and_then(Item::line)
            .filter(|l| l.size >= LARGER * body)
            .map(|l| (l.block, l.size, utf16_len(&l.text)));
        let Some((block, size, mut length)) = first else {
            i = j;
            continue;
        };
        while let Some(l) = items.get(j).and_then(Item::line)
            && l.block == block
            && l.size == size
        {
            length = length.saturating_add(utf16_len(&l.text));
            j += 1;
        }
        let run = items.get_mut(i..j).unwrap_or_default();
        let worded = run
            .iter()
            .filter_map(Item::line)
            .any(|l| l.text.chars().any(is_word));
        if j - i <= 3 && length <= 200 && worded {
            for (k, item) in run.iter_mut().enumerate() {
                if let Item::Line(l) = item {
                    l.heading = (size != 0.0).then_some(size);
                    l.head = k == 0;
                }
            }
        }
        i = j;
    }
    let mut sizes: Vec<f64> = items
        .iter()
        .filter_map(Item::line)
        .filter_map(|l| l.heading)
        .collect();
    sizes.sort_by(|a, b| crate::tables::order(*b, *a));
    sizes.dedup();
    let level = |size: f64| {
        sizes
            .iter()
            .position(|&s| s == size)
            .map_or(0, |i| i.saturating_add(1).min(6))
    };
    // A bold line by itself is a heading one level below.
    let bold_level = sizes.len().saturating_add(1).clamp(2, 6);

    // Where the lines of each block end on the right.
    let mut rights: HashMap<usize, f64> = HashMap::new();
    for l in items.iter().filter_map(Item::line) {
        let r = rights.entry(l.block).or_insert(0.0);
        *r = r.max(l.x1);
    }

    let mut w = Writer {
        page,
        hrefs: &links.hrefs,
        out: Vec::new(),
        open: None,
    };
    let mut list: Vec<Level> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let line = match item {
            Item::Table(t) => {
                w.close(&items);
                list.clear();
                if let Some(t) = found.get(*t) {
                    let md = pipe_table(page, t, &find, &links.hrefs);
                    w.part(md);
                }
                continue;
            }
            Item::Line(line) => line,
        };
        let prev = w
            .open
            .as_ref()
            .and_then(|o| items.get(o.last))
            .and_then(Item::line);
        let same_block = prev.is_some_and(|p| p.block == line.block);
        // The next line down, not a jump to another column.
        let follows =
            prev.is_some_and(|p| line.base > p.base && line.base - p.base <= 2.0 * line.size);
        let mut atoms = atoms_of(page, &line.glyphs, &find);

        if let Some(size) = line.heading {
            list.clear();
            match &mut w.open {
                Some(Open {
                    kind: Kind::Heading(_),
                    atoms: gathered,
                    last,
                }) if !line.head => {
                    join_line(gathered, atoms);
                    *last = i;
                }
                _ => {
                    w.close(&items);
                    w.open = Some(Open {
                        kind: Kind::Heading(level(size)),
                        atoms,
                        last: i,
                    });
                }
            }
            continue;
        }
        if line.mono {
            list.clear();
            let below = prev.is_some_and(|p| line.base > p.base);
            match &mut w.open {
                Some(Open {
                    kind: Kind::Code(lines),
                    last,
                    ..
                }) if below => {
                    lines.push(i);
                    *last = i;
                }
                _ => {
                    w.close(&items);
                    w.open = Some(Open {
                        kind: Kind::Code(vec![i]),
                        atoms: Vec::new(),
                        last: i,
                    });
                }
            }
            continue;
        }

        let mark = if line.flat {
            marker_of(page, line)
        } else {
            None
        };
        if let Some(mark) = mark
            && (mark.sure
                || !same_block
                || prev.is_none_or(|p| p.text.ends_with(['.', ':', ';', '!', '?']))
                || listed(page, line, &mark, items.get(i + 1), &list))
        {
            w.close(&items);
            // Eight levels at most: the indents of hostile text must not add up.
            let mut sibling = None;
            while list
                .last()
                .is_some_and(|l| list.len() >= 8 || l.x > line.x0 - 0.5 * line.size)
            {
                sibling = list.pop();
            }
            let indent: usize = list.iter().fold(0, |n, l| n.saturating_add(l.width));
            // Markdown has no lettered lists: they stay as text in a bullet.
            let number = mark
                .marker
                .strip_suffix(['.', ')'])
                .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
            let prefix = match number {
                Some(_) => format!("{} ", mark.marker),
                None if mark.ordered => format!("- {} ", mark.marker),
                None => "- ".to_owned(),
            };
            let kind = number.and_then(|_| mark.marker.chars().last());
            // Only a list starting at 1 may begin right under its parent's text.
            let apart = indent > 0
                && number.is_some_and(|n| n != "1")
                && sibling.and_then(|s| s.kind) != kind;
            list.push(Level {
                x: line.x0,
                width: number.map_or(2, |_| mark.marker.len().saturating_add(1)),
                kind,
            });
            w.open = Some(Open {
                kind: Kind::Item {
                    prefix: " ".repeat(indent) + &prefix,
                    apart,
                },
                atoms: atoms.split_off(mark.at.min(atoms.len())),
                last: i,
            });
            continue;
        }
        let in_item = matches!(
            w.open,
            Some(Open {
                kind: Kind::Item { .. },
                ..
            })
        );
        let indented_under =
            in_item && list.last().is_some_and(|l| line.x0 > l.x + 0.5 * line.size);
        let ended = prev.is_some_and(|p| matches(&patterns::LEADER, &p.text));
        let right = rights.get(&line.block).copied();
        let wrapped = |p: &Line| same_block && !broken(page, p, line, right);
        if in_item
            && !ended
            && prev.is_some_and(|p| {
                if indented_under {
                    same_block || follows
                } else {
                    wrapped(p)
                }
            })
        {
            if let Some(open) = &mut w.open {
                join_line(&mut open.atoms, atoms);
                open.last = i;
            }
            continue;
        }

        let block_of = |i: Option<usize>| i.and_then(|i| items.get(i)).and_then(Item::line);
        let alone = block_of(i.checked_sub(1)).is_none_or(|l| l.block != line.block)
            && block_of(i.checked_add(1)).is_none_or(|l| l.block != line.block);
        if line.bold
            && line.size >= body
            && utf16_len(&line.text) <= 80
            && !line.text.ends_with(['.', ',', ';'])
            && line.text.chars().any(is_word)
            && alone
        {
            w.close(&items);
            list.clear();
            let md = w.heading(bold_level, &atoms);
            w.part(md);
            continue;
        }

        // A first line indented under a finished sentence starts a paragraph.
        let indented = same_block
            && prev.is_some_and(|p| {
                line.x0 - p.x0 > 0.8 * line.size
                    && p.text.ends_with(['.', '!', '?', ':', '"', '\u{201d}'])
            });
        let go_on = !ended && !indented && prev.is_some_and(wrapped);
        match &mut w.open {
            Some(Open {
                kind: Kind::Paragraph,
                atoms: gathered,
                last,
            }) if go_on => {
                join_line(gathered, atoms);
                *last = i;
            }
            _ => {
                w.close(&items);
                list.clear();
                w.open = Some(Open {
                    kind: Kind::Paragraph,
                    atoms,
                    last: i,
                });
            }
        }
    }
    w.close(&items);

    let mut md = String::new();
    for (i, part) in w.out.iter().enumerate() {
        if i > 0 {
            let tight =
                part.item && !part.apart && w.out.get(i.saturating_sub(1)).is_some_and(|p| p.item);
            md.push_str(if tight { "\n" } else { "\n\n" });
        }
        md.push_str(&part.md);
    }
    if !md.is_empty() {
        md.push('\n');
    }
    md
}

impl Document {
    /// Page `index` (0-based) as GitHub Flavored Markdown: headings,
    /// paragraphs, lists, tables, code blocks, bold, italic, and web and
    /// mail links. Images aren't written. Empty for a page with no text,
    /// else ending in one newline.
    pub fn page_markdown(&self, index: usize, opts: &MarkdownOptions) -> Result<String> {
        let text = self.page_text(
            index,
            &TextOptions {
                dedupe: opts.dedupe,
                ligatures: opts.ligatures,
                reading_order: opts.reading_order,
            },
        )?;
        if text.blocks.is_empty() {
            return Ok(String::new());
        }
        let (found, chars) = if opts.tables {
            self.find_page_tables(index, &text, opts.borderless)?
        } else {
            (Vec::new(), page_chars(&text))
        };
        let links = link_boxes(&self.links(index)?, &self.page_info(index)?);
        Ok(write_markdown(&text, &chars, &found, &links))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_compile() {
        for p in [
            &patterns::UNSPACED,
            &patterns::PUNCT,
            &patterns::STARTS,
            &patterns::LEADER,
        ] {
            assert!(p.is_some());
        }
    }

    #[test]
    fn destinations() {
        assert_eq!(
            destination("https://e.com/a (b)?q=<x>&copy;&#38;&x=1\u{a0}é"),
            "https://e.com/a%20%28b%29?q=%3Cx%3E\\&copy;\\&#38;&x=1%C2%A0é"
        );
        assert!(web_or_mail("HTTPS://e.com") && web_or_mail("Mailto:a@b"));
        assert!(!web_or_mail("javascript:alert(1)") && !web_or_mail("ht"));
    }

    #[test]
    fn what_opens_a_tag_or_an_entity() {
        for yes in ["b>", "/p", "!--", "?x", "1@example.com", "東京@x"] {
            assert!(tag(yes), "{yes}");
        }
        for no in ["", " b", "1 < 2", "@x"] {
            assert!(!tag(no), "{no}");
        }
        assert!(!tag(&format!("{}@", "1".repeat(101))));
        for yes in ["amp;", "#38;", "#x26;", "#X26;"] {
            assert!(entity(yes), "{yes}");
        }
        for no in ["a;", "amp", "#;", "#x;", "#123456789;", " amp;"] {
            assert!(!entity(no), "{no}");
        }
    }

    #[test]
    fn markers() {
        for yes in ["1.", "12)", "a.", "A)", "(3)", "(b)"] {
            assert!(ordered(yes), "{yes}");
        }
        for no in ["A.", "(A)", "1", "1234.", "ab)"] {
            assert!(!ordered(no), "{no}");
        }
        assert!(bullet("•") && bullet("-") && !bullet("--") && !bullet("x"));
    }
}
