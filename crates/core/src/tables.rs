//! Finding a page's tables (D296): [`Document::page_tables`], with the same
//! results as the JavaScript binding's `pageTables` (D281), whose
//! `tables.js` this follows function by function. Ruled lines come from the
//! page's drawing (`render/lines.rs`), text from [`Document::page_text`].
//! All coordinates are displayed-page points (origin top left, y down).
//!
//! Text and lines are rounded as the JavaScript sees them: the JSON of
//! `textPage` and the numbers of the SVG both keep three decimals. So do
//! its sorts and its comparisons of UTF-16 lengths.

use std::cell::Cell;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use crate::document::Document;
use crate::error::Result;
use crate::text::{TextChar, TextOptions, TextPage};

pub use crate::markdown::MarkdownOptions;

/// What [`Document::page_tables`] does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TableOptions {
    /// As [`TextOptions::dedupe`]. Default true.
    pub dedupe: bool,
    /// As [`TextOptions::ligatures`]. Default false.
    pub ligatures: bool,
    /// Also find tables with no lines, from aligned columns of short text.
    /// Default false.
    pub borderless: bool,
}

impl Default for TableOptions {
    fn default() -> Self {
        TableOptions {
            dedupe: true,
            ligatures: false,
            borderless: false,
        }
    }
}

/// What marks a table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableBorders {
    /// Crossing lines.
    Grid,
    /// Horizontal rules only.
    Rows,
    /// Space alone.
    None,
}

impl TableBorders {
    /// `"grid"`, `"rows"` or `"none"`.
    pub fn as_str(self) -> &'static str {
        match self {
            TableBorders::Grid => "grid",
            TableBorders::Rows => "rows",
            TableBorders::None => "none",
        }
    }
}

/// A table of a page.
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    /// `[x0 y0 x1 y1]` in displayed-page coordinates.
    pub bbox: [f64; 4],
    pub borders: TableBorders,
    pub column_count: usize,
    /// The text of every position, `rows.len()` × `column_count`. A merged
    /// cell's text is at its top left position, and empty at the others.
    pub rows: Vec<Vec<String>>,
    /// The cells, row by row.
    pub cells: Vec<TableCell>,
}

/// A cell, which may span rows and columns.
#[derive(Debug, Clone, PartialEq)]
pub struct TableCell {
    /// 0-based.
    pub row: usize,
    pub column: usize,
    pub row_span: usize,
    pub column_span: usize,
    pub bbox: [f64; 4],
    /// Lines joined by `\n`.
    pub text: String,
}

/// Lines this close are one line.
const SNAP: f64 = 2.5;
/// Pieces of one line this close are joined (dashes, per-cell borders).
const JOIN: f64 = 3.0;
/// Lines this close cross.
const TOUCH: f64 = 3.0;
/// Shorter joined lines are dropped.
const MIN_LINE: f64 = 6.0;
// Bounds: the input is hostile.
pub(crate) const MAX_SEGMENTS: usize = 100_000;
const MAX_LINES: usize = 3000;
const MAX_CELLS: usize = 20_000;
const MAX_PAGE_CELLS: usize = 50_000;
const MAX_GRIDS: usize = 300;
const MAX_COLUMNS: usize = 40;

/// A drawn line along one axis: its position across, and its ends.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Rule {
    pub at: f64,
    pub from: f64,
    pub to: f64,
}

/// The straight segments of a page close to an axis, in drawing order.
#[derive(Debug, Default)]
pub(crate) struct Ruled {
    pub h: Vec<Rule>,
    pub v: Vec<Rule>,
    /// The edges of shaded boxes, kept apart from drawn lines.
    pub edges_h: Vec<Rule>,
    pub edges_v: Vec<Rule>,
}

// ---- What JavaScript does ----

/// A number as `textPage`'s JSON holds it: three decimals.
pub(crate) fn rounded(v: f64) -> f64 {
    let m = (v * 1000.0).round();
    if m.is_finite() && m.abs() < 9e15 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
        let n = (m as i64) as f64;
        n / 1000.0
    } else {
        0.0
    }
}

/// JavaScript's `Math.round`: halves go up.
pub(crate) fn js_round(v: f64) -> f64 {
    let f = v.floor();
    if v - f >= 0.5 { f + 1.0 } else { f }
}

/// The order of a `(a, b) => a - b` sort: -0 and 0 are equal.
pub(crate) fn order(a: f64, b: f64) -> Ordering {
    (a + 0.0).total_cmp(&(b + 0.0))
}

/// JavaScript's `\s` and `trim()`: Unicode's spaces and the byte order mark,
/// not U+0085.
pub(crate) fn js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{FEFF}'
}

/// A string's `.length`.
pub(crate) fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// The first index of sorted `list` for which `below` is false, probing as
/// the JavaScript does (a list that isn't quite sorted gives the same).
pub(crate) fn lower_bound<T>(list: &[T], below: impl Fn(&T) -> bool) -> usize {
    let (mut lo, mut hi) = (0, list.len());
    while lo < hi {
        let mid = lo.midpoint(hi);
        if list.get(mid).is_some_and(&below) {
            lo = mid.saturating_add(1);
        } else {
            hi = mid;
        }
    }
    lo
}

fn at(list: &[f64], i: usize) -> f64 {
    list.get(i).copied().unwrap_or(f64::NAN)
}

fn median(values: impl Iterator<Item = f64>) -> f64 {
    let mut s: Vec<f64> = values.collect();
    s.sort_by(|a, b| order(*a, *b));
    s.get(s.len() >> 1).copied().unwrap_or(0.0)
}

// ---- Patterns ----

/// A constant pattern, compiled once. `None` only if it were wrong, which a
/// test checks.
pub(crate) type Pattern = LazyLock<Option<Regex>>;

macro_rules! pattern {
    ($name:ident, $re:expr) => {
        pub(crate) static $name: $crate::tables::Pattern =
            std::sync::LazyLock::new(|| regex::Regex::new($re).ok());
    };
}
pub(crate) use pattern;

mod patterns {
    // Han, kana, Hangul and fullwidth forms.
    pattern!(
        CJK,
        r"[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}\x{ff01}-\x{ff60}]"
    );
    pattern!(
        HAN_KANA,
        r"[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}]"
    );
    pattern!(LETTER, r"\p{L}");
    pattern!(WORD, r"[\p{L}\p{N}]");
    // A table of contents' dot leaders.
    pattern!(DOTS, r"\.{4}|(\. ){3}");
}

pub(crate) fn matches(re: &Pattern, s: &str) -> bool {
    re.as_ref().is_some_and(|r| r.is_match(s))
}

pub(crate) fn matches_char(re: &Pattern, c: char) -> bool {
    matches(re, c.encode_utf8(&mut [0; 4]))
}

/// `[\p{L}\p{N}]`.
pub(crate) fn is_word(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_alphanumeric()
    } else {
        matches_char(&patterns::WORD, c)
    }
}

fn is_letter(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_alphabetic()
    } else {
        matches_char(&patterns::LETTER, c)
    }
}

/// A bullet, or a number or letter with "." or ")".
fn bullet_text(s: &str) -> bool {
    let mut chars = s.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return "•◦▪▫‣●○■□➢➤❖·∙–—*+-\u{f0b7}\u{f0a7}\u{f0d8}".contains(c);
    }
    let s = s.strip_prefix('(').unwrap_or(s);
    let Some(body) = s.strip_suffix(['.', ')']) else {
        return false;
    };
    let digits = (1..=3).contains(&body.len()) && body.bytes().all(|b| b.is_ascii_digit());
    digits || (body.len() == 1 && body.bytes().all(|b| b.is_ascii_lowercase()))
}

// ---- Text ----

/// A character of the page.
#[derive(Debug, Clone)]
pub(crate) struct Char {
    pub c: char,
    pub x: f64,
    pub y: f64,
    pub x0: f64,
    pub x1: f64,
    pub base: f64,
    pub size: f64,
    pub space: bool,
    pub flat: bool,
    pub bold: bool,
    pub italic: bool,
    pub mono: bool,
    /// The line it is in, counted over the page.
    pub line: usize,
    /// Its place in reading order.
    pub i: usize,
    /// The table it is in.
    pub used: Option<usize>,
    /// The cell it was last put in, by `held`.
    cell: Cell<usize>,
}

/// A character of a cell's line: a character of the page, or the space
/// added between two pieces of a row, which takes its first one's place.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Glyph {
    pub at: usize,
    pub gap: bool,
}

impl Glyph {
    fn of(at: usize) -> Glyph {
        Glyph { at, gap: false }
    }

    pub(crate) fn c(self, page: &[Char]) -> char {
        match page.get(self.at) {
            Some(c) if !self.gap => c.c,
            _ => ' ',
        }
    }

    pub(crate) fn space(self, page: &[Char]) -> bool {
        self.gap || page.get(self.at).is_none_or(|c| c.space)
    }
}

/// Runs of characters with the same font, size and colour: a span of
/// `textPage`.
fn spans(chars: &[TextChar]) -> impl Iterator<Item = &[TextChar]> {
    chars
        .chunk_by(|a, b| a.font == b.font && (a.size - b.size).abs() < 0.01 && a.colour == b.colour)
}

/// Every character of a page's text, in reading order.
pub(crate) fn page_chars(text: &TextPage) -> Vec<Char> {
    // CJK fonts are often flagged as monospaced, but don't mean code.
    let mut cjk: HashSet<&str> = HashSet::new();
    let cjk_char = |c: char| c >= '\u{1100}' && matches_char(&patterns::CJK, c);
    for l in text.lines() {
        for span in spans(&l.chars) {
            let Some(font) = span.first().and_then(|c| text.fonts.get(c.font)) else {
                continue;
            };
            if font.style.mono && span.iter().any(|c| cjk_char(c.c)) {
                cjk.insert(&font.name);
            }
        }
    }
    let mut out: Vec<Char> = Vec::new();
    for (line, l) in text.lines().enumerate() {
        let flat = rounded(l.dir.0) > 0.99;
        for span in spans(&l.chars) {
            let Some(first) = span.first() else { continue };
            let font = text.fonts.get(first.font);
            let style = font.map(|f| f.style).unwrap_or_default();
            let mono = style.mono && !font.is_some_and(|f| cjk.contains(&*f.name));
            let size = rounded(first.size);
            for ch in span {
                let [a, b, c, d] = ch.quad;
                let xs = [rounded(a.0), rounded(b.0), rounded(c.0), rounded(d.0)];
                let [p, q, r, s] = xs;
                out.push(Char {
                    c: ch.c,
                    x: (p + q + r + s) / 4.0,
                    y: (rounded(a.1) + rounded(b.1) + rounded(c.1) + rounded(d.1)) / 4.0,
                    x0: xs.into_iter().fold(f64::INFINITY, f64::min),
                    x1: xs.into_iter().fold(f64::NEG_INFINITY, f64::max),
                    base: rounded(ch.origin.1),
                    size,
                    space: js_space(ch.c),
                    flat,
                    bold: style.bold,
                    italic: style.italic,
                    mono,
                    line,
                    i: out.len(),
                    used: None,
                    cell: Cell::new(usize::MAX),
                });
            }
        }
    }
    out
}

/// The characters of `sorted` (by y) whose centres are inside the box and
/// in no table.
fn inside(page: &[Char], sorted: &[usize], x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<usize> {
    let from = lower_bound(sorted, |&i| page.get(i).is_some_and(|c| c.y < y0));
    let mut out = Vec::new();
    for &i in sorted.get(from..).unwrap_or_default() {
        let Some(c) = page.get(i) else { break };
        if c.y > y1 {
            break;
        }
        if c.used.is_none() && c.x >= x0 && c.x <= x1 {
            out.push(i);
        }
    }
    out
}

/// The text lines of one cell: pieces on one baseline left to right, top to
/// bottom.
fn cell_lines(page: &[Char], mut chars: Vec<usize>) -> Vec<Vec<Glyph>> {
    struct Piece {
        line: usize,
        base: f64,
        size: f64,
        flat: bool,
        x: f64,
        chars: Vec<usize>,
    }
    chars.sort_by_key(|&i| page.get(i).map_or(0, |c| c.i));
    let mut pieces: Vec<Piece> = Vec::new();
    for i in chars {
        let Some(c) = page.get(i) else { continue };
        match pieces.last_mut() {
            Some(p) if p.line == c.line => p.chars.push(i),
            _ => pieces.push(Piece {
                line: c.line,
                base: c.base,
                size: c.size,
                flat: c.flat,
                x: c.x,
                chars: vec![i],
            }),
        }
    }
    if !pieces.iter().all(|p| p.flat) {
        return pieces
            .into_iter()
            .map(|p| p.chars.into_iter().map(Glyph::of).collect())
            .collect();
    }
    pieces.sort_by(|a, b| order(a.base, b.base));
    let mut rows: Vec<Vec<Piece>> = Vec::new();
    for p in pieces {
        match rows.last_mut() {
            Some(row) if row.first().is_some_and(|f| p.base - f.base < 0.3 * p.size) => row.push(p),
            _ => rows.push(vec![p]),
        }
    }
    rows.into_iter()
        .map(|mut row| {
            row.sort_by(|a, b| order(a.x, b.x));
            let mut line = Vec::new();
            for (i, p) in row.iter().enumerate() {
                if i > 0
                    && let Some(&first) = p.chars.first()
                {
                    line.push(Glyph {
                        at: first,
                        gap: true,
                    });
                }
                line.extend(p.chars.iter().map(|&i| Glyph::of(i)));
            }
            line
        })
        .collect()
}

/// The line's characters, one space between words, trimmed.
pub(crate) fn plain(page: &[Char], line: &[Glyph]) -> String {
    let text: String = line.iter().map(|g| g.c(page)).collect();
    text.split(js_space)
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn round(v: f64) -> f64 {
    js_round(v * 100.0) / 100.0 + 0.0
}

/// A cell's place in a grid.
#[derive(Debug, Clone, Copy)]
struct Slot {
    row: usize,
    column: usize,
    row_span: usize,
    column_span: usize,
}

/// The characters of each cell: those whose centres are in it. Sets each
/// character's `cell`.
fn held(page: &[Char], cells: &[Slot], xs: &[f64], ys: &[f64], chars: &[usize]) -> Vec<Vec<usize>> {
    let columns = xs.len().saturating_sub(1);
    let count = ys.len().saturating_sub(1);
    let mut owner = vec![usize::MAX; columns.saturating_mul(count)];
    for (n, c) in cells.iter().enumerate() {
        for r in c.row..c.row.saturating_add(c.row_span) {
            for k in c.column..c.column.saturating_add(c.column_span) {
                if let Some(o) = owner.get_mut(r.saturating_mul(columns).saturating_add(k)) {
                    *o = n;
                }
            }
        }
    }
    let mut out = vec![Vec::new(); cells.len()];
    let place = |edges: &[f64], v: f64| {
        lower_bound(edges, |&e| e < v)
            .saturating_sub(1)
            .min(edges.len().saturating_sub(2))
    };
    for &i in chars {
        let Some(c) = page.get(i) else { continue };
        let at = place(ys, c.y)
            .saturating_mul(columns)
            .saturating_add(place(xs, c.x));
        let n = owner.get(at).copied().unwrap_or(usize::MAX);
        c.cell.set(n);
        if let Some(list) = out.get_mut(n) {
            list.push(i);
        }
    }
    out
}

/// A table found, with the characters of each cell's lines and all the
/// characters it holds.
pub(crate) struct Found {
    pub table: Table,
    pub lines: Vec<Vec<Vec<Glyph>>>,
    pub chars: Vec<usize>,
}

/// A table from its column positions `xs`, row positions `ys` and cells.
fn build(
    page: &[Char],
    borders: TableBorders,
    xs: &[f64],
    ys: &[f64],
    cells: &[Slot],
    chars: Vec<usize>,
) -> Found {
    let columns = xs.len().saturating_sub(1);
    let count = ys.len().saturating_sub(1);
    let mut rows = vec![vec![String::new(); columns]; count];
    let lines: Vec<Vec<Vec<Glyph>>> = held(page, cells, xs, ys, &chars)
        .into_iter()
        .map(|c| cell_lines(page, c))
        .collect();
    let out = cells
        .iter()
        .zip(&lines)
        .map(|(c, lines)| {
            let text = lines
                .iter()
                .map(|l| plain(page, l))
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            if let Some(t) = rows.get_mut(c.row).and_then(|r| r.get_mut(c.column)) {
                t.clone_from(&text);
            }
            TableCell {
                row: c.row,
                column: c.column,
                row_span: c.row_span,
                column_span: c.column_span,
                bbox: [
                    at(xs, c.column),
                    at(ys, c.row),
                    at(xs, c.column.saturating_add(c.column_span)),
                    at(ys, c.row.saturating_add(c.row_span)),
                ]
                .map(round),
                text,
            }
        })
        .collect();
    Found {
        table: Table {
            bbox: [at(xs, 0), at(ys, 0), at(xs, columns), at(ys, count)].map(round),
            borders,
            column_count: columns,
            rows,
            cells: out,
        },
        lines,
        chars,
    }
}

// ---- Lines ----

/// Snap close parallel segments to one position and join the pieces.
fn join(mut segments: Vec<Rule>) -> Vec<Rule> {
    segments.sort_by(|a, b| order(a.at, b.at).then_with(|| order(a.from, b.from)));
    let mut lines: Vec<Rule> = Vec::new();
    let end = |lines: &mut Vec<Rule>, line: Option<Rule>| {
        if let Some(l) = line
            && l.to - l.from >= MIN_LINE
        {
            lines.push(l);
        }
    };
    let mut rest = segments.as_slice();
    while let Some(first) = rest.first() {
        let (mut sum, mut weight) = (0.0, 0.0);
        let mut n = 0usize;
        for s in rest {
            if n > 0 && s.at - first.at > SNAP {
                break;
            }
            let w = s.to - s.from;
            sum += s.at * w;
            weight += w;
            n = n.saturating_add(1);
        }
        let position = sum / weight;
        let (group, after) = rest.split_at(n.min(rest.len()));
        rest = after;
        let mut group = group.to_vec();
        group.sort_by(|a, b| order(a.from, b.from));
        let mut line: Option<Rule> = None;
        for s in group {
            match &mut line {
                Some(l) if s.from - l.to <= JOIN => l.to = l.to.max(s.to),
                _ => {
                    end(&mut lines, line);
                    line = Some(Rule {
                        at: position,
                        from: s.from,
                        to: s.to,
                    });
                }
            }
        }
        end(&mut lines, line);
    }
    if lines.len() > MAX_LINES {
        // A drawing, not a table: keep the longest.
        lines.sort_by(|a, b| order(b.to - b.from, a.to - a.from));
        lines.truncate(MAX_LINES);
        lines.sort_by(|a, b| order(a.at, b.at).then_with(|| order(a.from, b.from)));
    }
    lines
}

/// Drawn lines with the shading edges that stand apart from them: an edge a
/// few points inside a border is a cell's padding, not another line.
fn with_edges(mut rules: Vec<Rule>, edges: Vec<Rule>) -> Vec<Rule> {
    let apart: Vec<Rule> = edges
        .into_iter()
        .filter(|e| {
            let first = lower_bound(&rules, |l| l.at < e.at - 7.0);
            !rules
                .get(first..)
                .unwrap_or_default()
                .iter()
                .take(64)
                .take_while(|r| r.at <= e.at + 7.0)
                .any(|r| e.to.min(r.to) - e.from.max(r.from) >= 0.5 * (e.to - e.from))
        })
        .collect();
    rules.extend(apart);
    join(rules)
}

// ---- Ruled grids ----

/// The root of `i`, halving the path to it.
fn find(parent: &mut [usize], mut i: usize) -> usize {
    loop {
        let p = parent.get(i).copied().unwrap_or(i);
        if p == i {
            return i;
        }
        let up = parent.get(p).copied().unwrap_or(p);
        if let Some(slot) = parent.get_mut(i) {
            *slot = up;
        }
        i = up;
    }
}

fn union(parent: &mut [usize], a: usize, b: usize) {
    let a = find(parent, a);
    let b = find(parent, b);
    if let Some(slot) = parent.get_mut(a) {
        *slot = b;
    }
}

/// A group of crossing lines; `across` are indices into the page's `h`.
struct Group {
    across: Vec<usize>,
    h: Vec<Rule>,
    v: Vec<Rule>,
}

/// Groups of crossing lines.
fn components(h: &[Rule], v: &[Rule]) -> Vec<Group> {
    let n = h.len().saturating_add(v.len());
    let mut parent: Vec<usize> = (0..n).collect();
    for (j, line) in v.iter().enumerate() {
        let first = lower_bound(h, |l| l.at < line.from - TOUCH);
        for (i, across) in h.iter().enumerate().skip(first) {
            if across.at > line.to + TOUCH {
                break;
            }
            if line.at >= across.from - TOUCH && line.at <= across.to + TOUCH {
                union(&mut parent, i, h.len().saturating_add(j));
            }
        }
    }
    let mut group_of = vec![usize::MAX; n];
    let mut groups: Vec<Group> = Vec::new();
    for i in 0..n {
        let root = find(&mut parent, i);
        let Some(g) = group_of.get_mut(root) else {
            continue;
        };
        if *g == usize::MAX {
            *g = groups.len();
            groups.push(Group {
                across: Vec::new(),
                h: Vec::new(),
                v: Vec::new(),
            });
        }
        let Some(group) = groups.get_mut(*g) else {
            continue;
        };
        if let Some(line) = h.get(i) {
            group.across.push(i);
            group.h.push(*line);
        } else if let Some(line) = v.get(i.saturating_sub(h.len())) {
            group.v.push(*line);
        }
    }
    groups
}

/// Line positions across a grid, with a border added on an open side.
fn positions(across: &[Rule], along: &[Rule]) -> Vec<f64> {
    let mut out: Vec<f64> = across.iter().map(|l| l.at).collect();
    out.sort_by(|a, b| order(*a, *b));
    out.dedup_by(|a, b| a == b);
    for first in [true, false] {
        // The outermost end that at least two of the crossing lines share.
        let sign = if first { 1.0 } else { -1.0 };
        let mut ends: Vec<f64> = along
            .iter()
            .map(|l| if first { l.from } else { l.to } * sign)
            .collect();
        ends.sort_by(|a, b| order(*a, *b));
        let Some(edge) = ends
            .windows(2)
            .find(|w| matches!(w, [e, next] if next - e <= JOIN))
            .and_then(|w| w.first())
            .map(|e| e * sign)
        else {
            continue;
        };
        let outer = if first { out.first() } else { out.last() };
        if outer.is_none_or(|&o| (o - edge) * sign > 8.0) {
            if first {
                out.insert(0, edge);
            } else {
                out.push(edge);
            }
        }
    }
    out
}

/// Lines by their position.
type ByPosition = HashMap<u64, Vec<Rule>>;

fn by_position(lines: &[Rule]) -> ByPosition {
    let mut map = ByPosition::new();
    for l in lines {
        map.entry((l.at + 0.0).to_bits()).or_default().push(*l);
    }
    for list in map.values_mut() {
        list.sort_by(|a, b| order(a.from, b.from));
    }
    map
}

/// Whether the line cluster at `at` covers position `p`.
fn covers(by_at: &ByPosition, at: f64, p: f64) -> bool {
    let Some(list) = by_at.get(&(at + 0.0).to_bits()) else {
        return false;
    };
    let i = lower_bound(list, |l| l.to < p);
    list.get(i).is_some_and(|l| l.from <= p)
}

/// The cells of a grid: lattice squares joined where no line separates
/// them, as rectangles.
fn lattice(xs: &[f64], ys: &[f64], vs: &[Rule], hs: &[Rule]) -> Vec<Slot> {
    let columns = xs.len().saturating_sub(1);
    let rows = ys.len().saturating_sub(1);
    let size = columns.saturating_mul(rows);
    let mut parent: Vec<usize> = (0..size).collect();
    let (v_at, h_at) = (by_position(vs), by_position(hs));
    for r in 0..rows {
        for k in 0..columns {
            let n = r.saturating_mul(columns).saturating_add(k);
            let (k1, r1) = (k.saturating_add(1), r.saturating_add(1));
            if k1 < columns && !covers(&v_at, at(xs, k1), (at(ys, r) + at(ys, r1)) / 2.0) {
                union(&mut parent, n, n.saturating_add(1));
            }
            if r1 < rows && !covers(&h_at, at(ys, r1), (at(xs, k) + at(xs, k1)) / 2.0) {
                union(&mut parent, n, n.saturating_add(columns));
            }
        }
    }
    let root: Vec<usize> = (0..size).map(|i| find(&mut parent, i)).collect();
    // A group that is no rectangle is cut into rectangles.
    let mut done = vec![false; size];
    let mut cells = Vec::new();
    for r in 0..rows {
        for k in 0..columns {
            let n = r.saturating_mul(columns).saturating_add(k);
            if done.get(n) != Some(&false) {
                continue;
            }
            let free =
                |done: &[bool], m: usize| done.get(m) == Some(&false) && root.get(m) == root.get(n);
            let mut w = 1usize;
            while k.saturating_add(w) < columns && free(&done, n.saturating_add(w)) {
                w = w.saturating_add(1);
            }
            let mut ht = 1usize;
            while r.saturating_add(ht) < rows {
                let below = n.saturating_add(ht.saturating_mul(columns));
                if !(0..w).all(|q| free(&done, below.saturating_add(q))) {
                    break;
                }
                ht = ht.saturating_add(1);
            }
            for y in 0..ht {
                let from = n.saturating_add(y.saturating_mul(columns));
                if let Some(run) = done.get_mut(from..from.saturating_add(w)) {
                    run.fill(true);
                }
            }
            cells.push(Slot {
                row: r,
                column: k,
                row_span: ht,
                column_span: w,
            });
        }
    }
    cells
}

/// A bullet or check box: it belongs to the words after it, however far.
fn is_mark(c: char) -> bool {
    "•◦▪▫‣●○■□☐☑☒➢➤❖∙\u{20de}\u{f0a7}\u{f0b7}\u{f0d8}".contains(c)
}

/// Single letters with a space between: "T O T A L".
fn letter_spaced(s: &str) -> bool {
    let mut words = 0usize;
    for word in s.split(' ') {
        let mut chars = word.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) if is_letter(c) => words = words.saturating_add(1),
            _ => return false,
        }
    }
    words >= 2
}

/// Merged intervals of intervals sorted by start, bridging gaps under `gap`.
fn merge(sorted: impl IntoIterator<Item = (f64, f64)>, gap: f64) -> Vec<(f64, f64)> {
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (x0, x1) in sorted {
        match out.last_mut() {
            Some(last) if x0 - last.1 < gap => last.1 = last.1.max(x1),
            _ => out.push((x0, x1)),
        }
    }
    out
}

/// The line's characters that aren't spaces.
fn ink<'a>(page: &'a [Char], line: &[Glyph]) -> Vec<&'a Char> {
    line.iter()
        .filter(|g| !g.space(page))
        .filter_map(|g| page.get(g.at))
        .collect()
}

/// The runs of a line as `[x0, x1]`, ended by a gap of 0.7 x the size.
/// Letter-spaced text ("T O T A L", "科 目") is one run.
fn text_runs(page: &[Char], line: &[Glyph]) -> Vec<(f64, f64)> {
    let mut chars = ink(page, line);
    if chars.is_empty() {
        return Vec::new();
    }
    chars.sort_by(|a, b| order(a.x0, b.x0));
    let boxes: Vec<(f64, f64)> = chars
        .iter()
        .enumerate()
        .map(|(i, c)| match chars.get(i.saturating_add(1)) {
            Some(next) if is_mark(c.c) && is_word(next.c) && next.x0 - c.x1 < 4.0 * c.size => {
                (c.x0, c.x1.max(next.x0))
            }
            _ => (c.x0, c.x1),
        })
        .collect();
    let gap = if letter_spaced(&plain(page, line)) {
        f64::INFINITY
    } else {
        0.7 * median(chars.iter().map(|c| c.size))
    };
    merge(boxes, gap)
}

/// Cells merged only because a separator is missing from their row, as in
/// striped tables, split at each column line that text stands on both sides
/// of and none runs across.
fn split_merged(
    page: &[Char],
    cells: &[Slot],
    xs: &[f64],
    ys: &[f64],
    chars: &[usize],
) -> Vec<Slot> {
    let in_cell = held(page, cells, xs, ys, chars);
    let mut out = Vec::with_capacity(cells.len());
    for (cell, held) in cells.iter().zip(in_cell) {
        let flat = held.iter().all(|&i| page.get(i).is_some_and(|c| c.flat));
        if cell.column_span < 2 || !flat {
            out.push(*cell);
            continue;
        }
        let (mut first, mut last) = (f64::INFINITY, f64::NEG_INFINITY);
        let mut across = Vec::new();
        for line in cell_lines(page, held) {
            for (a, b) in text_runs(page, &line) {
                first = first.min((a + b) / 2.0);
                last = last.max((a + b) / 2.0);
                // A point of overhang is not a run across the line.
                if b - a > 2.0 {
                    across.push((a + 1.0, b - 1.0));
                }
            }
        }
        across.sort_by(|a, b| order(a.0, b.0));
        let spans = merge(across, 0.0);
        let end = cell.column.saturating_add(cell.column_span);
        let mut cuts = vec![cell.column];
        let mut s = 0usize;
        for k in cell.column.saturating_add(1)..end {
            let x = at(xs, k);
            while spans.get(s).is_some_and(|span| span.1 <= x) {
                s = s.saturating_add(1);
            }
            if first < x && last >= x && !spans.get(s).is_some_and(|span| span.0 < x) {
                cuts.push(k);
            }
        }
        for (i, &k) in cuts.iter().enumerate() {
            let next = cuts.get(i.saturating_add(1)).copied().unwrap_or(end);
            out.push(Slot {
                column: k,
                column_span: next.saturating_sub(k),
                ..*cell
            });
        }
    }
    out
}

/// A figure, or the dashes that stand for none.
fn figure(text: &str) -> bool {
    text.bytes().any(|b| b.is_ascii_digit())
        || (!text.is_empty() && text.chars().all(|c| matches!(c, '-' | '–' | '—')))
}

/// Rows ruled only between their columns, as in statements, split into one
/// row per line. A row is split when it has 4 lines or more and text in 3
/// columns or more, 4 lines in 5 have text in the first column and in 2 of 3
/// of those columns, and 4 in 5 of the pieces after the first column are
/// figures. So wrapped text side by side stays one row.
fn split_rows(
    page: &[Char],
    cells: Vec<Slot>,
    xs: &[f64],
    ys: &[f64],
    chars: &[usize],
) -> (Vec<Slot>, Vec<f64>) {
    let in_cell = held(page, &cells, xs, ys, chars);
    let count = ys.len().saturating_sub(1);
    let mut in_row = vec![Vec::new(); count];
    let mut tall = vec![false; count];
    for (n, c) in cells.iter().enumerate() {
        if let Some(row) = in_row.get_mut(c.row) {
            row.push(n);
        }
        if c.row_span > 1 {
            let end = c.row.saturating_add(c.row_span).min(count);
            if let Some(run) = tall.get_mut(c.row..end) {
                run.fill(true);
            }
        }
    }
    // The edges of each row's lines, where it is to be split.
    let cut = |r: usize, row: &Vec<usize>| -> Option<Vec<f64>> {
        let filled: Vec<usize> = row
            .iter()
            .copied()
            .filter(|&n| {
                in_cell
                    .get(n)
                    .is_some_and(|c| c.iter().any(|&i| page.get(i).is_some_and(|c| !c.space)))
            })
            .collect();
        if tall.get(r) != Some(&false) || filled.len() < 3 {
            return None;
        }
        let first = filled.first().copied()?;
        if cells.get(first)?.column > 0 {
            return None;
        }
        let all: Vec<usize> = filled
            .iter()
            .filter_map(|&n| in_cell.get(n))
            .flatten()
            .copied()
            .collect();
        let lines = baselines(page, &all);
        if lines.len() < 4 || !all.iter().all(|&i| page.get(i).is_some_and(|c| c.flat)) {
            return None;
        }
        let (mut full, mut pieces, mut figures) = (0usize, 0usize, 0usize);
        for line in &lines {
            let mut parts: Vec<(usize, String)> = Vec::new();
            let mut part_of: HashMap<usize, usize> = HashMap::new();
            for c in line.chars.iter().filter_map(|&i| page.get(i)) {
                let n = c.cell.get();
                let p = *part_of.entry(n).or_insert_with(|| {
                    parts.push((n, String::new()));
                    parts.len().saturating_sub(1)
                });
                if let Some((_, text)) = parts.get_mut(p) {
                    text.push(c.c);
                }
            }
            if part_of.contains_key(&first)
                && parts.len() as f64 >= (2.0 / 3.0) * filled.len() as f64
            {
                full = full.saturating_add(1);
            }
            for (n, text) in &parts {
                if *n == first {
                    continue;
                }
                pieces = pieces.saturating_add(1);
                if figure(text) {
                    figures = figures.saturating_add(1);
                }
            }
        }
        if (full as f64) < 0.8 * lines.len() as f64 || (figures as f64) < 0.8 * pieces as f64 {
            return None;
        }
        let groups: Vec<Vec<usize>> = (0..lines.len()).map(|i| vec![i]).collect();
        let (top, bottom) = (at(ys, r), at(ys, r.saturating_add(1)));
        Some(row_edges(&lines, &groups, top, bottom, &[]))
    };
    let cuts: Vec<Option<Vec<f64>>> = in_row
        .iter()
        .enumerate()
        .map(|(r, row)| cut(r, row))
        .collect();
    let total = cuts.iter().fold(0usize, |n, c| {
        n.saturating_add(c.as_ref().map_or(1, |c| c.len().saturating_sub(1)))
    });
    if total.saturating_mul(xs.len().saturating_sub(1)) > MAX_CELLS {
        return (cells, ys.to_vec());
    }
    let mut edges = vec![at(ys, 0)];
    let mut start = vec![0usize];
    for (r, cut) in cuts.iter().enumerate() {
        match cut {
            Some(c) => edges.extend_from_slice(c.get(1..).unwrap_or_default()),
            None => edges.push(at(ys, r.saturating_add(1))),
        }
        start.push(edges.len().saturating_sub(1));
    }
    let start_of = |r: usize| start.get(r).copied().unwrap_or(0);
    let mut out = Vec::new();
    for (r, row) in in_row.iter().enumerate() {
        let split = cuts.get(r).is_some_and(Option::is_some);
        let end = if split {
            start_of(r.saturating_add(1))
        } else {
            start_of(r).saturating_add(1)
        };
        for at in start_of(r)..end {
            for c in row.iter().filter_map(|&n| cells.get(n)) {
                let row_span = if split {
                    1
                } else {
                    start_of(r.saturating_add(c.row_span)).saturating_sub(start_of(r))
                };
                out.push(Slot {
                    row: at,
                    row_span,
                    ..*c
                });
            }
        }
    }
    (out, edges)
}

/// Positions without the slivers: an empty strip under 8 points wide (double
/// lines, cell spacing), and a line no cell ends at.
fn trim(
    page: &[Char],
    edges: &[f64],
    chars: &[usize],
    coordinate: impl Fn(&Char) -> f64,
    separates: &[bool],
) -> Vec<f64> {
    let mut used = vec![false; edges.len()];
    for c in chars.iter().filter_map(|&i| page.get(i)) {
        let v = coordinate(c);
        let i = lower_bound(edges, |&e| e < v).checked_sub(1);
        if !c.space
            && let Some(u) = i.and_then(|i| used.get_mut(i))
        {
            *u = true;
        }
    }
    let mut out = vec![at(edges, 0)];
    for i in 1..edges.len() {
        let last = i.saturating_add(1) == edges.len();
        if !last && separates.get(i) != Some(&true) {
            continue;
        }
        let before = i.saturating_sub(1);
        if used.get(before) != Some(&true) && at(edges, i) - at(edges, before) < 8.0 {
            if last
                && out.len() > 1
                && let Some(end) = out.last_mut()
            {
                *end = at(edges, i);
            }
            continue;
        }
        out.push(at(edges, i));
    }
    out
}

/// The table a group of crossing lines makes, or none.
fn grid_table(
    page: &[Char],
    group: &Group,
    sorted: &[usize],
    page_area: f64,
    budget: &mut usize,
) -> Option<Found> {
    let xs = positions(&group.v, &group.h);
    let ys = positions(&group.h, &group.v);
    if xs.len() < 3 || ys.len() < 3 {
        return None;
    }
    let size = xs
        .len()
        .saturating_sub(1)
        .saturating_mul(ys.len().saturating_sub(1));
    if size > MAX_CELLS || size > *budget {
        return None;
    }
    *budget = budget.saturating_sub(size);
    let chars = inside(
        page,
        sorted,
        at(&xs, 0),
        at(&ys, 0),
        at(&xs, xs.len().saturating_sub(1)),
        at(&ys, ys.len().saturating_sub(1)),
    );
    if chars.is_empty() {
        return None;
    }
    // Drop the lines that separate nothing, then the slivers.
    let (vs, hs) = (by_position(&group.v), by_position(&group.h));
    let separates = |edges: &[f64], across: &[f64], by_at: &ByPosition| -> Vec<bool> {
        edges
            .iter()
            .map(|&e| {
                across
                    .windows(2)
                    .any(|w| matches!(w, [p, q] if covers(by_at, e, (p + q) / 2.0)))
            })
            .collect()
    };
    let sx = separates(&xs, &ys, &vs);
    let sy = separates(&ys, &xs, &hs);
    let xs = trim(page, &xs, &chars, |c| c.x, &sx);
    let ys = trim(page, &ys, &chars, |c| c.y, &sy);
    if xs.len() < 3 || ys.len() < 3 {
        return None;
    }
    let cells = lattice(&xs, &ys, &group.v, &group.h);
    // Judged as drawn: splitting must not make a drawing over text pass.
    let drawn = build(page, TableBorders::Grid, &xs, &ys, &cells, chars);
    if !plausible(page, &drawn, &xs, &ys, page_area) {
        return None;
    }
    let chars = drawn.chars;
    let merged = split_merged(page, &cells, &xs, &ys, &chars);
    let (cells, ys) = split_rows(page, merged, &xs, &ys, &chars);
    Some(build(page, TableBorders::Grid, &xs, &ys, &cells, chars))
}

/// Whether a grid reads as a table, not a chart, a drawing or the page's
/// layout.
fn plausible(page: &[Char], found: &Found, xs: &[f64], ys: &[f64], page_area: f64) -> bool {
    let Found {
        table,
        lines,
        chars,
    } = found;
    let filled = table.cells.iter().filter(|c| !c.text.is_empty()).count();
    if filled < 2 {
        return false;
    }
    // Mostly empty: a chart's grid lines, graph paper.
    if table.cells.len() >= 12 && (filled as f64) < 0.2 * table.cells.len() as f64 {
        return false;
    }
    // Whole rows and columns without text: a drawing, a floor plan, a chart
    // with labels here and there. Blank forms keep a header in every column.
    let empty_rows = table
        .rows
        .iter()
        .filter(|r| r.iter().all(String::is_empty))
        .count();
    let empty_columns = (0..table.column_count)
        .filter(|&k| {
            table
                .rows
                .iter()
                .all(|r| r.get(k).is_none_or(String::is_empty))
        })
        .count();
    if empty_rows as f64 > 0.4 * table.rows.len() as f64
        && empty_columns as f64 > 0.4 * table.column_count as f64
    {
        return false;
    }
    // Words cut by the lines: a drawing over running text.
    let cut = chars
        .windows(2)
        .filter(|w| {
            let [a, b] = w else { return false };
            let (Some(a), Some(b)) = (page.get(*a), page.get(*b)) else {
                return false;
            };
            a.line == b.line
                && b.i == a.i.saturating_add(1)
                && !a.space
                && !b.space
                && a.cell.get() != b.cell.get()
        })
        .count();
    if cut as f64 > f64::max(2.0, 0.25 * filled as f64) {
        return false;
    }
    // The page's layout (a frame with a header or a sidebar): a large grid
    // with few cells, one of which holds most of the text in many lines.
    let area = (at(xs, xs.len().saturating_sub(1)) - at(xs, 0))
        * (at(ys, ys.len().saturating_sub(1)) - at(ys, 0));
    if area > 0.45 * page_area
        && (table.column_count <= 2 || table.rows.len() <= 2)
        && table.cells.len() <= 9
    {
        let total: usize = table.cells.iter().map(|c| utf16_len(&c.text)).sum();
        let bulk = |(c, lines): (&TableCell, &Vec<Vec<Glyph>>)| {
            lines.len() > 20 && utf16_len(&c.text) as f64 > 0.6 * total as f64
        };
        if table.cells.iter().zip(lines).any(bulk) {
            return false;
        }
    }
    true
}

// ---- Columns from whitespace ----

/// A visual row: characters on one baseline.
struct Row {
    base: f64,
    size: f64,
    chars: Vec<usize>,
}

/// Characters grouped into visual rows by baseline, top to bottom.
fn baselines(page: &[Char], chars: &[usize]) -> Vec<Row> {
    let mut list: Vec<(usize, &Char)> = chars
        .iter()
        .filter_map(|&i| Some((i, page.get(i)?)))
        .filter(|(_, c)| !c.space && c.flat)
        .collect();
    list.sort_by(|a, b| order(a.1.base, b.1.base));
    let mut rows: Vec<Row> = Vec::new();
    for (i, c) in list {
        match rows.last_mut() {
            Some(row) if c.base - row.base <= 0.5 * f64::max(c.size, row.size) => {
                row.chars.push(i);
                if c.size > row.size {
                    row.size = c.size;
                    row.base = c.base;
                }
            }
            _ => rows.push(Row {
                base: c.base,
                size: c.size,
                chars: vec![i],
            }),
        }
    }
    for r in &mut rows {
        r.chars.sort_by(|&a, &b| {
            order(
                page.get(a).map_or(0.0, |c| c.x0),
                page.get(b).map_or(0.0, |c| c.x0),
            )
        });
    }
    rows
}

/// The `[x0, x1]` of characters.
fn extents<'a>(page: &'a [Char], chars: &'a [usize]) -> impl Iterator<Item = (f64, f64)> + 'a {
    chars
        .iter()
        .filter_map(|&i| page.get(i))
        .map(|c| (c.x0, c.x1))
}

/// Column positions: the outer edges and the middle of each gutter between
/// `spans`.
fn column_edges(spans: &[(f64, f64)], x0: f64, x1: f64) -> Vec<f64> {
    let mut out = vec![x0];
    out.extend(spans.windows(2).filter_map(|w| match w {
        [a, b] => Some((a.1 + b.0) / 2.0),
        _ => None,
    }));
    out.push(x1);
    out
}

/// The cells of rows of text in columns `xs`: a run of text across a column
/// boundary makes a merged cell. `groups` are the rows of `rows` in each.
fn gutter_cells(
    page: &[Char],
    rows: &[Row],
    groups: &[Vec<usize>],
    xs: &[f64],
    gap: f64,
) -> Vec<Slot> {
    let columns = xs.len().saturating_sub(1);
    let column = |v: f64| {
        lower_bound(xs, |&e| e < v)
            .saturating_sub(1)
            .min(columns.saturating_sub(1))
    };
    let mut cells = Vec::new();
    for (row, group) in groups.iter().enumerate() {
        let mut spans = Vec::new();
        for r in group.iter().filter_map(|&r| rows.get(r)) {
            for (a, b) in merge(extents(page, &r.chars), gap) {
                let (from, to) = (column(a + 0.5), column(b - 0.5));
                if to > from {
                    spans.push((from, to));
                }
            }
        }
        spans.sort_by_key(|s| s.0);
        let mut s = 0usize;
        let mut k = 0usize;
        while k < columns {
            let mut end = k;
            while let Some(&(from, to)) = spans.get(s)
                && from <= end
            {
                end = end.max(to);
                s = s.saturating_add(1);
            }
            cells.push(Slot {
                row,
                column: k,
                row_span: 1,
                column_span: end.saturating_sub(k).saturating_add(1),
            });
            k = end.saturating_add(1);
        }
    }
    cells
}

/// Row positions from the baselines of each group of rows.
fn row_edges(
    rows: &[Row],
    groups: &[Vec<usize>],
    top: f64,
    bottom: f64,
    rules: &[Rule],
) -> Vec<f64> {
    let mut ys = vec![top];
    for pair in groups.windows(2) {
        let [above, below] = pair else { continue };
        let above = above.last().and_then(|&r| rows.get(r));
        let below = below.first().and_then(|&r| rows.get(r));
        let (Some(above), Some(below)) = (above, below) else {
            continue;
        };
        let rule = rules
            .iter()
            .find(|r| r.at > above.base - 0.2 * above.size && r.at < below.base - 0.2 * below.size);
        ys.push(match rule {
            Some(r) => r.at,
            None => (above.base + below.base) / 2.0 - 0.25 * below.size,
        });
    }
    ys.push(bottom);
    ys
}

/// Words in a line; Chinese and Japanese have no spaces, so two characters
/// are one.
fn word_count(text: &str) -> f64 {
    let cjk = text
        .chars()
        .filter(|&c| c >= '\u{2e80}' && matches_char(&patterns::HAN_KANA, c))
        .count();
    text.split(' ').count() as f64 + cjk as f64 / 2.0
}

/// The cells of each column that don't span others, with their lines.
fn column_lines(found: &Found, column_count: usize) -> Vec<Vec<&Vec<Vec<Glyph>>>> {
    let mut columns: Vec<Vec<&Vec<Vec<Glyph>>>> = vec![Vec::new(); column_count];
    for (c, lines) in found.table.cells.iter().zip(&found.lines) {
        if c.column_span <= 1
            && let Some(list) = columns.get_mut(c.column)
        {
            list.push(lines);
        }
    }
    columns
}

/// Whether the columns read as running text, lines that fill their column:
/// two such columns, or one of 10 lines or more beside one other.
fn prose(page: &[Char], found: &Found, xs: &[f64]) -> bool {
    let table = &found.table;
    let (mut columns, mut total, mut count) = (0usize, 0usize, 0usize);
    let by_column = column_lines(found, table.column_count);
    for (k, cells_of) in by_column.iter().enumerate() {
        let (mut cells, mut full) = (0usize, 0usize);
        for line in cells_of.iter().flat_map(|l| l.iter()) {
            let chars = ink(page, line);
            let (Some(first), Some(last)) = (chars.first(), chars.last()) else {
                continue;
            };
            let text = plain(page, line);
            cells = cells.saturating_add(1);
            total = total.saturating_add(utf16_len(&text));
            count = count.saturating_add(1);
            let width = at(xs, k.saturating_add(1)) - at(xs, k);
            if last.x1 - first.x0 >= 0.8 * width && word_count(&text) >= 4.0 {
                full = full.saturating_add(1);
            }
        }
        if cells < 3 || (full as f64) < 0.5 * cells as f64 {
            continue;
        }
        columns = columns.saturating_add(1);
        if cells >= 10 && table.column_count == 2 {
            return true;
        }
    }
    columns >= 2 || total > count.saturating_mul(60)
}

/// Whether enough rows have two or more cells with text.
fn tabular(table: &Table, share: f64) -> bool {
    let rows = table
        .rows
        .iter()
        .filter(|r| r.iter().filter(|c| !c.is_empty()).count() >= 2)
        .count();
    rows as f64 >= share * table.rows.len() as f64
}

fn bulleted(table: &Table) -> bool {
    table
        .rows
        .iter()
        .all(|r| r.first().is_none_or(|c| c.is_empty() || bullet_text(c)))
}

// ---- Horizontal rules only (booktabs) ----

/// Whether `rule` sits just under a line of text of its own width.
fn underline(page: &[Char], rule: &Rule, sorted: &[usize]) -> bool {
    let (mut x0, mut x1) = (f64::INFINITY, f64::NEG_INFINITY);
    let first = lower_bound(sorted, |&i| {
        page.get(i).is_some_and(|c| c.y < rule.at - 30.0)
    });
    for &i in sorted.get(first..).unwrap_or_default().iter().take(5000) {
        let Some(c) = page.get(i) else { break };
        if c.y > rule.at {
            break;
        }
        let below = rule.at - c.base;
        if !c.space
            && c.x >= rule.from - 2.0
            && c.x <= rule.to + 2.0
            && below >= -0.5
            && below <= 0.22 * c.size
        {
            x0 = x0.min(c.x0);
            x1 = x1.max(c.x1);
        }
    }
    (x0 - rule.from).abs() <= 2.5 && (x1 - rule.to).abs() <= 2.5
}

/// Runs of rules whose `key` is within 3 of the first's.
fn near(mut list: Vec<Rule>, key: impl Fn(&Rule) -> f64) -> Vec<Vec<Rule>> {
    list.sort_by(|a, b| order(key(a), key(b)));
    let mut out: Vec<Vec<Rule>> = Vec::new();
    for r in list {
        match out.last_mut() {
            Some(set) if set.first().is_some_and(|f| key(&r) - key(f) <= 3.0) => set.push(r),
            _ => out.push(vec![r]),
        }
    }
    out
}

/// Sets of rules with the same left and right ends, each top to bottom.
fn rule_sets(rules: Vec<Rule>) -> Vec<Vec<Rule>> {
    let long = rules
        .into_iter()
        .filter(|r| r.to - r.from >= 60.0)
        .collect();
    near(long, |r| r.from)
        .into_iter()
        .flat_map(|set| near(set, |r| r.to))
        .filter(|set| set.len() >= 3)
        .map(|mut set| {
            set.sort_by(|a, b| order(a.at, b.at));
            set
        })
        .collect()
}

/// The leftmost start and rightmost end of rules.
fn ends(rules: &[Rule]) -> (f64, f64) {
    rules
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), r| {
            (a.min(r.from), b.max(r.to))
        })
}

/// A set of rules cut where the text between two is prose, or a wide empty
/// gap.
fn cut_rules(page: &[Char], set: &[Rule], sorted: &[usize]) -> Vec<Vec<Rule>> {
    let (from, to) = ends(set);
    let mut out = Vec::new();
    let mut part: Vec<Rule> = set.iter().take(1).copied().collect();
    for pair in set.windows(2) {
        let [above, below] = pair else { continue };
        let chars = inside(page, sorted, from - 2.0, above.at, to + 2.0, below.at);
        let rows = baselines(page, &chars);
        let gap = if rows.is_empty() {
            below.at - above.at > 30.0
        } else {
            rows.iter().any(|r| {
                merge(extents(page, &r.chars), 0.9 * r.size)
                    .iter()
                    .any(|(a, b)| b - a > 0.85 * (to - from))
            })
        };
        if gap {
            out.push(std::mem::take(&mut part));
        }
        part.push(*below);
    }
    out.push(part);
    out.retain(|p| p.len() >= 3);
    out
}

/// Whether a row of text has something in every column.
fn fills(page: &[Char], row: &Row, xs: &[f64]) -> bool {
    let mut k = 1usize;
    for c in row.chars.iter().filter_map(|&i| page.get(i)) {
        if c.x >= at(xs, k.saturating_sub(1)) && c.x < at(xs, k) {
            k = k.saturating_add(1);
        }
    }
    k == xs.len()
}

fn ruled_table(page: &[Char], rules: &[Rule], sorted: &[usize]) -> Option<Found> {
    let (from, to) = ends(rules);
    let (top, bottom) = (rules.first()?.at, rules.last()?.at);
    let chars = inside(page, sorted, from - 2.0, top, to + 2.0, bottom);
    let rows = baselines(page, &chars);
    if rows.len() < 2 {
        return None;
    }
    // The space between two rules that each row is in; -1 above the first.
    let bands: Vec<usize> = rows
        .iter()
        .map(|r| lower_bound(rules, |l| l.at < r.base - 0.2 * r.size))
        .collect();
    let size = median(rows.iter().map(|r| r.size));
    // The header may span columns, so the gutters come from the body.
    let mut body: Vec<&Row> = rows
        .iter()
        .zip(&bands)
        .filter(|(_, b)| **b >= 2)
        .map(|(r, _)| r)
        .collect();
    if body.len() < 2 {
        body = rows.iter().collect();
    }
    let mut inked: Vec<(f64, f64)> = body.iter().flat_map(|r| extents(page, &r.chars)).collect();
    inked.sort_by(|a, b| order(a.0, b.0));
    let spans = merge(inked, 0.7 * size);
    if spans.len() < 2 || spans.len() > MAX_COLUMNS {
        return None;
    }
    let (mut x0, mut x1) = (from, to);
    for (a, b) in extents(page, &chars) {
        x0 = x0.min(a);
        x1 = x1.max(b);
    }
    let xs = column_edges(&spans, x0, x1);
    // A line with an empty first column continues the row above. With rules
    // under most rows, so does any line that leaves some column empty.
    let separate =
        rules.len() >= 4 && rules.len().saturating_sub(1) as f64 >= 0.6 * rows.len() as f64;
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        let last = groups.last().and_then(|g| g.last()).copied();
        let joins = last.is_some_and(|last| {
            let above = rows.get(last).map_or(f64::NAN, |l| l.base);
            let indented = r
                .chars
                .first()
                .and_then(|&c| page.get(c))
                .is_some_and(|c| c.x > at(&xs, 1));
            let continued =
                (separate && !fills(page, r, &xs)) || (indented && r.base - above <= 1.5 * r.size);
            bands.get(last) == bands.get(i) && continued
        });
        match groups.last_mut() {
            Some(group) if joins => group.push(i),
            _ => groups.push(vec![i]),
        }
    }
    if groups.len() < 2 || groups.len().saturating_mul(xs.len().saturating_sub(1)) > MAX_CELLS {
        return None;
    }
    let ys = row_edges(&rows, &groups, top, bottom, rules);
    let cells = gutter_cells(page, &rows, &groups, &xs, 0.7 * size);
    let found = build(page, TableBorders::Rows, &xs, &ys, &cells, chars);
    (tabular(&found.table, 0.6) && !bulleted(&found.table) && !prose(page, &found, &xs))
        .then_some(found)
}

// ---- No rules ----

/// Whether the cells of each column line up, left, right or centred, and the
/// columns are set in one size: labels scattered over a drawing or a map,
/// and a large title beside a list, are not.
fn aligned(page: &[Char], found: &Found, size: f64) -> bool {
    let mut sizes = Vec::new();
    for cells_of in column_lines(found, found.table.column_count) {
        let inks: Vec<Vec<&Char>> = cells_of
            .iter()
            .flat_map(|l| l.iter())
            .map(|line| ink(page, line))
            .filter(|i| !i.is_empty())
            .collect();
        if inks.is_empty() {
            continue;
        }
        sizes.push(median(
            inks.iter().filter_map(|i| i.first()).map(|c| c.size),
        ));
        let lined = |edge: &dyn Fn(&[&Char]) -> f64| {
            let all: Vec<f64> = inks.iter().map(|i| edge(i)).collect();
            let mid = median(all.iter().copied());
            let close = all.iter().filter(|v| (*v - mid).abs() <= size).count();
            close as f64 >= 0.7 * all.len() as f64
        };
        let left = |i: &[&Char]| i.first().map_or(0.0, |c| c.x0);
        let right = |i: &[&Char]| i.last().map_or(0.0, |c| c.x1);
        let centre = |i: &[&Char]| (left(i) + right(i)) / 2.0;
        if !lined(&left) && !lined(&right) && !lined(&centre) {
            return false;
        }
    }
    let largest = sizes.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let smallest = sizes.iter().copied().fold(f64::INFINITY, f64::min);
    largest <= 1.3 * smallest
}

/// A row of a page read for tables without lines.
struct Parts {
    /// The runs of text in it.
    parts: Vec<(f64, f64)>,
    /// The spaces on its baseline.
    spaces: Vec<usize>,
}

/// Whether a run of rows reads as a table without any lines.
fn borderless_table(
    page: &[Char],
    rows: &[Row],
    parts: &[Parts],
    spans: &[(f64, f64)],
) -> Option<Found> {
    let mut chars: Vec<usize> = rows.iter().flat_map(|r| r.chars.iter().copied()).collect();
    let size = median(rows.iter().map(|r| r.size));
    let xs = column_edges(spans, spans.first()?.0, spans.last()?.1);
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        match groups.last_mut() {
            Some(group) if p.parts.len() < 2 => group.push(i),
            _ => groups.push(vec![i]),
        }
    }
    if groups.len() < 3 || groups.len().saturating_mul(xs.len().saturating_sub(1)) > MAX_CELLS {
        return None;
    }
    if chars.iter().all(|&i| page.get(i).is_some_and(|c| c.mono)) {
        return None;
    }
    let (top, bottom) = (rows.first()?, rows.last()?);
    let ys = row_edges(
        rows,
        &groups,
        top.base - top.size,
        bottom.base + 0.3 * bottom.size,
        &[],
    );
    let cells = gutter_cells(page, rows, &groups, &xs, size);
    // The rows carry no spaces, so add them back.
    chars.extend(parts.iter().flat_map(|p| p.spaces.iter().copied()));
    let found = build(page, TableBorders::None, &xs, &ys, &cells, chars);
    let table = &found.table;
    let texts: Vec<usize> = table
        .cells
        .iter()
        .filter(|c| !c.text.is_empty())
        .map(|c| utf16_len(&c.text))
        .collect();
    if median(texts.iter().map(|&n| n as f64)) > 30.0 {
        return None;
    }
    let long = texts.iter().filter(|&&n| n > 40).count();
    if table.column_count == 2 && long as f64 > 0.1 * texts.len() as f64 {
        return None;
    }
    if !tabular(table, 0.7)
        || bulleted(table)
        || prose(page, &found, &xs)
        || !aligned(page, &found, size)
    {
        return None;
    }
    // A table of contents: dot leaders, or titles and rising page numbers.
    let dotted = table
        .rows
        .iter()
        .filter(|r| matches(&patterns::DOTS, &r.join(" ")))
        .count();
    if dotted as f64 >= 0.5 * table.rows.len() as f64 {
        return None;
    }
    let mut last = table
        .rows
        .iter()
        .filter_map(|r| r.last())
        .filter(|t| !t.is_empty());
    let mut above = 0u32;
    let numbers = last.all(|t| {
        let digits = t.len() <= 4 && t.bytes().all(|b| b.is_ascii_digit());
        let n = t.parse::<u32>().unwrap_or(0);
        let rises = digits && n >= above;
        above = n;
        rises
    });
    if table.column_count == 2 && numbers {
        return None;
    }
    Some(found)
}

fn borderless_tables(page: &[Char], sorted: &[usize]) -> Vec<Found> {
    let free: Vec<usize> = sorted
        .iter()
        .copied()
        .filter(|&i| page.get(i).is_some_and(|c| c.used.is_none()))
        .collect();
    let rows = baselines(page, &free);
    let mut spaces: Vec<(usize, f64)> = free
        .iter()
        .filter_map(|&i| Some((i, page.get(i)?)))
        .filter(|(_, c)| c.space && c.flat)
        .map(|(i, c)| (i, c.base))
        .collect();
    spaces.sort_by(|a, b| order(a.1, b.1));
    let parts: Vec<Parts> = rows
        .iter()
        .map(|r| {
            let first = lower_bound(&spaces, |s| s.1 < r.base - 0.3 * r.size);
            Parts {
                parts: merge(extents(page, &r.chars), r.size),
                spaces: spaces
                    .get(first..)
                    .unwrap_or_default()
                    .iter()
                    .take_while(|s| s.1 <= r.base + 0.3 * r.size)
                    .map(|s| s.0)
                    .collect(),
            }
        })
        .collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < rows.len() {
        let mut j = i.saturating_add(1);
        let Some(first) = parts.get(i) else { break };
        let mut spans = first.parts.clone();
        if spans.len() < 2 || spans.len() > MAX_COLUMNS {
            i = j;
            continue;
        }
        while let (Some(r), Some(p), Some(above)) =
            (rows.get(j), parts.get(j), rows.get(j.saturating_sub(1)))
        {
            if r.base - above.base > 2.5 * r.size || p.parts.len() > MAX_COLUMNS {
                break;
            }
            let mut both: Vec<(f64, f64)> = spans.iter().chain(&p.parts).copied().collect();
            both.sort_by(|a, b| order(a.0, b.0));
            let merged = merge(both, r.size);
            if merged.len() < 2 || merged.len() > MAX_COLUMNS {
                break;
            }
            // One piece of text goes on a row only under a later column,
            // close by.
            if p.parts.len() < 2 {
                let later = p
                    .parts
                    .first()
                    .zip(spans.first())
                    .is_some_and(|(part, span)| part.0 > span.1);
                if !(merged.len() == spans.len() && later && r.base - above.base <= 1.5 * r.size) {
                    break;
                }
            }
            let run = j.saturating_sub(i);
            if merged.len() < spans.len() && run >= 3 {
                break;
            }
            spans = merged;
            j = j.saturating_add(1);
        }
        if j.saturating_sub(i) >= 3
            && let (Some(run), Some(run_parts)) = (rows.get(i..j), parts.get(i..j))
            && let Some(found) = borderless_table(page, run, run_parts, &spans)
        {
            out.push(found);
        }
        i = j;
    }
    out
}

// ---- The page ----

fn contains(a: [f64; 4], b: [f64; 4]) -> bool {
    let ([a0, a1, a2, a3], [b0, b1, b2, b3]) = (a, b);
    b0 >= a0 - 2.0 && b1 >= a1 - 2.0 && b2 <= a2 + 2.0 && b3 <= a3 + 2.0
}

/// Sort as V8 sorts a short array: the first run, then insertion by binary
/// search. The order of tables is not a total one ("within 5 points, by
/// x"), which the standard sort may refuse.
fn sort_as_js<T: Copy>(list: &mut [T], compare: impl Fn(&T, &T) -> Ordering) {
    if list.len() < 2 {
        return;
    }
    let less = |list: &[T], a: usize, b: usize| {
        list.get(a)
            .zip(list.get(b))
            .is_some_and(|(a, b)| compare(a, b) == Ordering::Less)
    };
    let descending = less(list, 1, 0);
    let mut sorted = 2;
    while sorted < list.len() && less(list, sorted, sorted.saturating_sub(1)) == descending {
        sorted = sorted.saturating_add(1);
    }
    if descending && let Some(run) = list.get_mut(..sorted) {
        run.reverse();
    }
    for start in sorted..list.len() {
        let Some(&pivot) = list.get(start) else { break };
        let (mut left, mut right) = (0, start);
        while left < right {
            let mid = left.midpoint(right);
            if list
                .get(mid)
                .is_some_and(|m| compare(&pivot, m) == Ordering::Less)
            {
                right = mid;
            } else {
                left = mid.saturating_add(1);
            }
        }
        if let Some(run) = list.get_mut(left..=start) {
            run.rotate_right(1);
        }
    }
}

/// The tables of a page from its `chars` and drawn lines, in reading order.
/// Each character inside one is marked `used` with the table's index.
pub(crate) fn find_tables(
    page: &mut [Char],
    ruled: Ruled,
    (width, height): (f64, f64),
    borderless: bool,
) -> Vec<Found> {
    let mut sorted: Vec<usize> = (0..page.len()).collect();
    sorted.sort_by(|&a, &b| {
        order(
            page.get(a).map_or(0.0, |c| c.y),
            page.get(b).map_or(0.0, |c| c.y),
        )
    });
    let h = with_edges(join(ruled.h), ruled.edges_h);
    let v = with_edges(join(ruled.v), ruled.edges_v);
    let mut tables: Vec<Found> = Vec::new();
    let take = |page: &mut [Char], tables: &mut Vec<Found>, found: Found| {
        for &i in &found.chars {
            if let Some(c) = page.get_mut(i) {
                c.used = Some(tables.len());
            }
        }
        tables.push(found);
    };

    let mut budget = MAX_PAGE_CELLS;
    let groups = components(&h, &v)
        .into_iter()
        .filter(|g| !g.v.is_empty() && g.h.len().saturating_add(g.v.len()) >= 3)
        .take(MAX_GRIDS);
    let mut grids: Vec<(Found, Vec<usize>)> = Vec::new();
    for group in groups {
        if let Some(found) = grid_table(page, &group, &sorted, width * height, &mut budget) {
            grids.push((found, group.across));
        }
    }
    // Text goes in one table: of two grids holding the same, the one with
    // more cells stays and the other is left out.
    grids.sort_by_key(|g| std::cmp::Reverse(g.0.table.cells.len()));
    let mut taken = vec![false; h.len()];
    for (found, across) in grids {
        let overlaps = found
            .chars
            .iter()
            .filter_map(|&i| page.get(i))
            .any(|c| !c.space && c.used.is_some());
        if overlaps {
            continue;
        }
        take(page, &mut tables, found);
        for i in across {
            if let Some(t) = taken.get_mut(i) {
                *t = true;
            }
        }
    }

    let rules: Vec<Rule> = h
        .iter()
        .zip(&taken)
        .filter(|(l, taken)| !**taken && !underline(page, l, &sorted))
        .map(|(l, _)| *l)
        .collect();
    let mut parts = 0usize;
    for set in rule_sets(rules).into_iter().take(MAX_GRIDS) {
        for part in cut_rules(page, &set, &sorted) {
            if parts >= MAX_GRIDS {
                break;
            }
            parts = parts.saturating_add(1);
            if let Some(found) = ruled_table(page, &part, &sorted) {
                let b = found.table.bbox;
                let clash = tables
                    .iter()
                    .any(|t| contains(t.table.bbox, b) || contains(b, t.table.bbox));
                if !clash {
                    take(page, &mut tables, found);
                }
            }
        }
    }

    if borderless {
        for found in borderless_tables(page, &sorted) {
            take(page, &mut tables, found);
        }
    }

    // Top to bottom, then left to right; the characters follow their table.
    let corner: Vec<[f64; 4]> = tables.iter().map(|t| t.table.bbox).collect();
    let mut order_of: Vec<usize> = (0..tables.len()).collect();
    sort_as_js(&mut order_of, |&a, &b| {
        let [ax, ay, ..] = corner.get(a).copied().unwrap_or_default();
        let [bx, by, ..] = corner.get(b).copied().unwrap_or_default();
        if (ay - by).abs() > 5.0 {
            order(ay, by)
        } else {
            order(ax, bx)
        }
    });
    let mut new_index = vec![0usize; tables.len()];
    for (to, &from) in order_of.iter().enumerate() {
        if let Some(n) = new_index.get_mut(from) {
            *n = to;
        }
    }
    for c in page.iter_mut() {
        c.used = c.used.and_then(|t| new_index.get(t).copied());
    }
    let mut slots: Vec<Option<Found>> = tables.into_iter().map(Some).collect();
    order_of
        .into_iter()
        .filter_map(|i| slots.get_mut(i).and_then(Option::take))
        .collect()
}

impl Document {
    /// What [`find_tables`] makes of `text` and the lines page `index`
    /// draws, with the page's characters.
    pub(crate) fn find_page_tables(
        &self,
        index: usize,
        text: &TextPage,
        borderless: bool,
    ) -> Result<(Vec<Found>, Vec<Char>)> {
        // A page with no text has no tables, and needs no drawing.
        if text.blocks.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }
        let ruled = self.ruled_lines(index)?;
        let mut chars = page_chars(text);
        let size = (rounded(text.width), rounded(text.height));
        let tables = find_tables(&mut chars, ruled, size, borderless);
        Ok((tables, chars))
    }

    /// The tables of page `index` (0-based), top to bottom: ruled grids and
    /// tables with horizontal rules only, and with
    /// [`TableOptions::borderless`] also columns set apart by space alone.
    pub fn page_tables(&self, index: usize, opts: &TableOptions) -> Result<Vec<Table>> {
        let text = self.page_text(
            index,
            &TextOptions {
                dedupe: opts.dedupe,
                ligatures: opts.ligatures,
                ..TextOptions::default()
            },
        )?;
        let (tables, _) = self.find_page_tables(index, &text, opts.borderless)?;
        Ok(tables.into_iter().map(|t| t.table).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_compile() {
        for p in [
            &patterns::CJK,
            &patterns::HAN_KANA,
            &patterns::LETTER,
            &patterns::WORD,
            &patterns::DOTS,
        ] {
            assert!(p.is_some());
        }
    }

    #[test]
    fn rounding_as_javascript() {
        assert_eq!(js_round(2.5), 3.0);
        assert_eq!(js_round(-2.5), -2.0);
        assert_eq!(js_round(0.499_999_999_999_999_94), 0.0);
        assert_eq!(rounded(-0.0001).to_bits(), 0.0f64.to_bits());
        assert!(js_space('\u{FEFF}') && !js_space('\u{85}'));
    }

    #[test]
    fn bullets() {
        for yes in ["•", "-", "1.", "(12)", "a)", "(b."] {
            assert!(bullet_text(yes), "{yes}");
        }
        for no in ["", "1", "1234.", "A)", "ab.", "((1)"] {
            assert!(!bullet_text(no), "{no}");
        }
    }

    #[test]
    fn a_sort_that_is_not_an_order_ends() {
        let near = |a: &f64, b: &f64| {
            if (a - b).abs() > 5.0 {
                order(*a, *b)
            } else {
                Ordering::Greater
            }
        };
        let mut v: Vec<f64> = (0..200).map(|i| f64::from((i * 37) % 101)).collect();
        sort_as_js(&mut v, near);
        assert_eq!(v.len(), 200);
        let mut w = vec![3.0, 1.0, 2.0];
        sort_as_js(&mut w, |a, b| order(*a, *b));
        assert_eq!(w, [1.0, 2.0, 3.0]);
    }
}
