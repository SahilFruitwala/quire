//! Paragraphs from the lines of a column (step 9).

use std::collections::HashMap;

use crate::markdown::{Mark, leading_marker};

use super::super::model::{Align, Inline, Paragraph, Tab, TabKind};
use super::chars::{Atom, Line};
use super::runs::{Runs, Source, right_to_left, symbol};

/// The list marker taken off a paragraph's text (step 11).
#[derive(Debug, Clone)]
pub(super) struct Marker {
    pub text: String,
    pub ordered: bool,
    /// Where the marker and the text after it start, from the column's edge.
    pub at: f64,
    pub text_at: f64,
}

/// A paragraph with what document-wide decisions need of it.
#[derive(Debug, Default)]
pub(super) struct Para {
    pub p: Paragraph,
    /// The space it takes: from above its first baseline to below its last.
    pub top: f64,
    pub bottom: f64,
    pub size: f64,
    pub lines: usize,
    pub bold: bool,
    pub marker: Option<Marker>,
    /// Its last line reaches the column's end and no sentence ends there.
    pub open_end: bool,
    pub starts_lower: bool,
}

/// The edges text is set between.
#[derive(Debug, Clone, Copy)]
pub(super) struct Column {
    pub left: f64,
    pub right: f64,
}

/// A line with what the grouping asks of it.
struct Info {
    rtl: bool,
    bold: bool,
    /// The edges its text block reaches.
    edges: (f64, f64),
    /// The part of the column's width a line of its block may fall short of
    /// the edge and still have been wrapped there.
    spare: f64,
    /// Four lines or more, mostly full: running text.
    prose: bool,
    mark: Option<Mark>,
    text: String,
}

/// Whether a line ends a sentence or a clause that may end a paragraph.
fn ended(text: &str) -> bool {
    text.ends_with([
        '.', '!', '?', ':', '"', '\u{201d}', '。', '！', '？', '：', '…',
    ])
}

/// The middle of the sorted values.
pub(super) fn median(mut values: Vec<f64>) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    values.get(values.len() / 2).copied()
}

fn mark_of(line: &Line, source: Source) -> Option<Mark> {
    leading_marker(|i| {
        line.atoms.get(i).map(|a| match a {
            Atom::Ch(j) => source.chars.get(*j).map_or((' ', true), |c| (c.c, c.space)),
            _ => (' ', true),
        })
    })
}

fn mostly_right_to_left(lines: &[&Line], source: Source) -> bool {
    let (mut rtl, mut letters) = (0usize, 0usize);
    for c in lines.iter().flat_map(|l| l.chars(source.chars)) {
        if c.c.is_alphabetic() {
            letters = letters.saturating_add(1);
            rtl = rtl.saturating_add(usize::from(right_to_left(c.c)));
        }
    }
    rtl.saturating_mul(2) > letters
}

/// The edges of the text blocks that set their own: those of several lines
/// that were wrapped to their own width. Lines of any length, as verse or an
/// address has, are measured by the column.
#[allow(clippy::arithmetic_side_effects)] // f64 and small counts
fn block_edges(lines: &[Line], column: Column) -> HashMap<usize, (f64, f64)> {
    let mut blocks: HashMap<usize, Block> = HashMap::new();
    for l in lines {
        let b = blocks.entry(l.block).or_insert(Block {
            x0: l.x0,
            x1: l.x1,
            ..Block::default()
        });
        b.x0 = b.x0.min(l.x0);
        b.x1 = b.x1.max(l.x1);
        b.lines += 1;
        b.size = b.size.max(l.size);
    }
    for l in lines {
        if let Some(b) = blocks.get_mut(&l.block) {
            b.flush += usize::from(l.x1 >= b.x1 - 0.5 * l.size);
            b.near += usize::from(l.x1 >= b.x1 - 3.0 * l.size);
        }
    }
    let wide = 0.6 * (column.right - column.left);
    blocks
        .into_iter()
        .filter(|(_, b)| {
            // The last line may be any length.
            // A narrower block shows its width with more lines that reach it.
            let long = b.x1 - b.x0 >= wide || (b.lines > 3 && b.x1 - b.x0 >= 15.0 * b.size);
            let wrapped = b.lines > 1 && long && 10 * b.near >= 7 * (b.lines - 1);
            wrapped || (b.lines > 2 && b.flush + 1 >= b.lines)
        })
        .map(|(block, b)| (block, (b.x0, b.x1)))
        .collect()
}

/// How the lines of a text block end.
#[derive(Default)]
struct Block {
    x0: f64,
    x1: f64,
    lines: usize,
    size: f64,
    /// Lines that end at the block's edge, and near it.
    flush: usize,
    near: usize,
}

/// Per text block, how short a wrapped line may be: more where most lines
/// are full, as ragged prose is.
#[allow(clippy::arithmetic_side_effects)] // f64 and small counts
fn spares(lines: &[Line], edges: &[(f64, f64)], width: f64) -> HashMap<usize, (f64, bool)> {
    let mut blocks: HashMap<usize, (usize, usize)> = HashMap::new();
    let mut last: HashMap<usize, bool> = HashMap::new();
    for (l, edges) in lines.iter().zip(edges) {
        // A block's last line may be any length: count the one before it.
        let full = l.x1 >= edges.1 - 0.12 * width;
        let counts = blocks.entry(l.block).or_default();
        if let Some(before) = last.insert(l.block, full) {
            counts.0 += usize::from(before);
            counts.1 += 1;
        }
    }
    blocks
        .into_iter()
        .map(|(block, (full, all))| {
            let prose = all >= 2 && 10 * full >= 6 * all;
            // The block's last line is not counted: three are four.
            (block, (if prose { 0.12 } else { 0.03 }, prose && all >= 3))
        })
        .collect()
}

/// What is known of each line.
fn describe(lines: &[Line], source: Source, column: Column, lists: bool) -> Vec<Info> {
    let blocks = block_edges(lines, column);
    let edges: Vec<(f64, f64)> = lines
        .iter()
        .map(|l| *blocks.get(&l.block).unwrap_or(&(column.left, column.right)))
        .collect();
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    let spare = spares(lines, &edges, column.right - column.left);
    lines
        .iter()
        .zip(edges)
        .map(|(l, edges)| {
            let mut ink = l.chars(source.chars).filter(|c| !c.space);
            let (spare, prose) = spare.get(&l.block).copied().unwrap_or((0.03, false));
            Info {
                rtl: mostly_right_to_left(&[l], source),
                bold: ink.all(|c| source.faces.get(c.style.font).is_some_and(|f| f.bold)),
                edges,
                spare,
                prose,
                mark: lists.then(|| mark_of(l, source)).flatten(),
                text: l.text(source.chars),
            }
        })
        .collect()
}

/// The usual distance between baselines in the column.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn usual_pitch(lines: &[Line]) -> Option<f64> {
    median(
        lines
            .windows(2)
            .filter_map(|w| match w {
                [a, b] if (a.size - b.size).abs() < 0.5 => {
                    let gap = b.base - a.base;
                    (gap > 0.5 * a.size && gap < 3.0 * a.size).then_some(gap)
                }
                _ => None,
            })
            .collect(),
    )
}

/// Whether the line was begun on a new line on purpose: its first word had
/// room to spare after the line above, or beside it when both are centred.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn broken(prev: (&Line, &Info), next: (&Line, &Info), source: Source, column: Column) -> bool {
    if prev.1.text.ends_with(['-', '\u{ad}', '\u{2010}']) {
        return false;
    }
    let word: Vec<_> = next
        .0
        .atoms
        .iter()
        .skip_while(|a| matches!(a, Atom::Space))
        .map_while(|a| match a {
            Atom::Ch(i) => source.chars.get(*i).filter(|c| !c.space),
            _ => None,
        })
        .take(200)
        .collect();
    let Some(start) = word.first() else {
        return false;
    };
    // Chinese and Japanese wrap between any two characters.
    let cjk = start.c >= '\u{2e80}';
    let width = word.iter().fold(f64::NEG_INFINITY, |a, c| a.max(c.b[2]))
        - word.iter().fold(f64::INFINITY, |a, c| a.min(c.b[0]));
    let need = width + 0.3 * next.0.size;
    let (left, right) = prev.1.edges;
    let (before, after) = (prev.0.x0 - left, right - prev.0.x1);
    let middle = |l: &Line| f64::midpoint(l.x0, l.x1);
    let centred = before > 2.0 && after > 2.0 && (middle(prev.0) - middle(next.0)).abs() <= 2.0;
    let room = if centred {
        before + after
    } else if prev.1.rtl {
        // Mirrored: the line ends on the left.
        before
    } else {
        after
    };
    if cjk {
        // Room for more than two of them was left on purpose.
        room > (2.5 * next.0.size).max(prev.1.spare * (column.right - column.left))
    } else {
        room - need > prev.1.spare * (column.right - column.left)
    }
}

/// How a line goes on from the paragraph so far.
#[derive(Clone, Copy, PartialEq)]
enum Next {
    /// As running text.
    Wrapped,
    /// After a line break.
    Broken,
    /// It starts a paragraph of its own.
    New,
}

#[allow(clippy::arithmetic_side_effects)] // f64 only
fn next_line(
    group: &[(&Line, &Info)],
    next: (&Line, &Info),
    source: Source,
    column: Column,
    usual: Option<f64>,
) -> Next {
    let (Some(&first), Some(&prev)) = (group.first(), group.last()) else {
        return Next::New;
    };
    let size = prev.0.size;
    let dy = next.0.base - prev.0.base;
    // A labelled line begins a paragraph, which goes on at its text's edge.
    let hung = first.0.hang;
    if next.0.solo
        || prev.0.solo
        || next.0.hang.is_some()
        || hung.is_some_and(|x| (next.0.x0 - x).abs() > size)
        || dy <= 0.3 * size
        || (next.0.size - size).abs() > 0.15 * size
    {
        return Next::New;
    }
    let own = median(
        group
            .windows(2)
            .filter_map(|w| Some(w.get(1)?.0.base - w.first()?.0.base))
            .collect(),
    );
    let limit = own.map_or_else(
        || (1.25 * usual.unwrap_or(1.2 * size)).clamp(1.5 * size, 2.6 * size),
        |p| 1.25 * p,
    );
    if dy > limit {
        return Next::New;
    }
    let full = if prev.1.rtl {
        prev.0.x0 <= prev.1.edges.0 + 1.5 * size
    } else {
        prev.0.x1 >= prev.1.edges.1 - 1.5 * size
    };
    let done = ended(&prev.1.text);
    let item = first.1.mark.is_some();
    if let Some(mark) = &next.1.mark
        && (mark.sure || done || !full || item)
    {
        return Next::New;
    }
    // Text flush with a list marker is not the item going on.
    if item && !full && next.0.x0 <= first.0.x0 + 0.5 * size {
        return Next::New;
    }
    if prev.1.bold != next.1.bold && !full {
        return Next::New;
    }
    // A first line indented under a finished sentence.
    let under = done || (full && group.len() > 1);
    if !item && hung.is_none() && under && next.0.x0 - prev.0.x0 > 0.8 * size && !prev.1.rtl {
        let centred = (next.0.x0 + next.0.x1 - prev.0.x0 - prev.0.x1).abs() <= 4.0;
        if !centred {
            return Next::New;
        }
    }
    if broken(prev, next, source, column) {
        let short = prev.0.x1 - prev.0.x0 < 0.75 * (column.right - column.left);
        return match (done, short) {
            (false, true) => Next::Broken,
            // A fairly full line of running text was simply wrapped.
            (false, false) if prev.1.prose => Next::Wrapped,
            _ => Next::New,
        };
    }
    Next::Wrapped
}

/// A paragraph's alignment and indents from where its lines are.
#[derive(Default)]
struct Shape {
    align: Align,
    indent: f64,
    indent_end: f64,
    first_line: f64,
}

/// `spans` are the lines' starts and ends, mirrored for right-to-left text,
/// so that the start is always on the left.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn shape(spans: &[(f64, f64)], column: Column, size: f64) -> Shape {
    let (left, right) = (column.left, column.right);
    let Some(&(first_a, first_b)) = spans.first() else {
        return Shape::default();
    };
    let rest = spans.get(1..).unwrap_or_default();
    let low = |s: &[(f64, f64)]| s.iter().fold(f64::INFINITY, |m, l| m.min(l.0));
    let high = spans.iter().fold(f64::NEG_INFINITY, |m, l| m.max(l.1));
    let body_left = if rest.is_empty() { first_a } else { low(rest) };
    let head = spans
        .get(..spans.len().saturating_sub(1))
        .unwrap_or_default();
    // Lines that stop short of the edge together were wrapped to a width of
    // their own. Only then is the end indented, and not quite as far, so
    // that a font a shade wider doesn't wrap them sooner.
    let flush = head.iter().filter(|l| high - l.1 <= size).count();
    let start = Shape {
        align: Align::Start,
        indent: body_left - left,
        first_line: first_a - body_left,
        indent_end: if flush >= 3 && right - high > 4.0 * size {
            right - high - size
        } else {
            0.0
        },
    };
    // Short lines that end together are set against the end, not justified.
    let justified = !head.is_empty()
        && head
            .iter()
            .all(|l| l.1 >= right - 2.0 && l.1 - l.0 >= 0.6 * (right - left))
        && rest
            .iter()
            .take(rest.len().saturating_sub(1))
            .all(|l| (l.0 - body_left).abs() <= 2.0);
    if justified {
        return Shape {
            align: Align::Justify,
            indent_end: right - high,
            ..start
        };
    }
    let mid = f64::midpoint(left, right);
    let centre = f64::midpoint(first_a, first_b);
    let same_centre = spans
        .iter()
        .all(|l| (f64::midpoint(l.0, l.1) - centre).abs() <= 2.0);
    let inset = spans.iter().all(|l| l.0 > left + 2.0 && l.1 < right - 2.0);
    let starts_differ = rest.iter().any(|l| (l.0 - first_a).abs() > 2.0);
    let centred = same_centre
        && inset
        && if rest.is_empty() {
            (centre - mid).abs() <= 2.0 && first_a - left > size
        } else {
            starts_differ
        };
    if centred {
        let off = if (centre - mid).abs() > 4.0 {
            2.0 * (centre - mid)
        } else {
            0.0
        };
        return Shape {
            align: Align::Center,
            indent: off.max(0.0),
            indent_end: (-off).max(0.0),
            first_line: 0.0,
        };
    }
    let flush_end = spans.iter().all(|l| (l.1 - high).abs() <= 2.0) && high >= right - 2.0;
    let apart = if rest.is_empty() {
        first_a - left > 0.3 * (right - left)
    } else {
        starts_differ
    };
    if flush_end && apart {
        return Shape {
            align: Align::End,
            indent_end: right - high,
            ..Shape::default()
        };
    }
    start
}

/// The tab stops of a line that holds several pieces.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn tabs(line: &Line, source: Source, column: Column) -> Vec<Tab> {
    let mut out: Vec<Tab> = Vec::new();
    for (i, atom) in line.atoms.iter().enumerate() {
        let Atom::Tab { dots } = *atom else {
            continue;
        };
        let after = line.atoms.get(i.saturating_add(1)..).unwrap_or_default();
        let end = after
            .iter()
            .position(|a| matches!(a, Atom::Tab { .. }))
            .unwrap_or(after.len());
        let piece = super::chars::ink_box(after.get(..end).unwrap_or_default(), source.chars);
        if !piece[0].is_finite() {
            continue;
        }
        let last = end == after.len();
        let centred =
            (f64::midpoint(piece[0], piece[2]) - f64::midpoint(column.left, column.right)).abs()
                <= 3.0;
        let tab = if centred && !dots {
            // The middle of a header or footer in three parts.
            Tab {
                at: (column.right - column.left) / 2.0,
                kind: TabKind::Center,
                dots,
            }
        } else if last && piece[2] >= column.right - 3.0 {
            Tab {
                at: column.right - column.left,
                kind: TabKind::End,
                dots,
            }
        } else if dots {
            Tab {
                at: piece[2] - column.left,
                kind: TabKind::End,
                dots,
            }
        } else {
            Tab {
                at: piece[0] - column.left,
                kind: TabKind::Start,
                dots,
            }
        };
        if out.len() < 32 && out.last().is_none_or(|t| t.at < tab.at) {
            out.push(tab);
        }
    }
    out
}

/// The paragraph of `group`, whose entries say whether a line break comes
/// before them.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn build(
    group: &[(&Line, &Info)],
    breaks: &[bool],
    source: Source,
    column: Column,
    dropped: &mut String,
) -> Option<Para> {
    let (first, first_info) = *group.first()?;
    let (last, last_info) = *group.last()?;
    let lines: Vec<&Line> = group.iter().map(|g| g.0).collect();
    let rtl = mostly_right_to_left(&lines, source);
    let size = super::chars::common(lines.iter().map(|l| l.size));
    let mut runs = Runs::new(source);
    let mut marker = None;
    let mut skip = 0;
    if let Some(mark) = first_info.mark.as_ref().filter(|m| {
        // Lines that go back out past the item's text are a paragraph whose
        // first line is indented, and its number part of its words.
        let after = first.atoms.get(m.at..).unwrap_or_default();
        let text = super::chars::ink_box(after, source.chars);
        rtl || lines.len() < 2 || lines.iter().skip(1).any(|l| l.x0 > text[0] - 0.8 * size)
    }) {
        skip = mark.at;
        let after = first.atoms.get(skip..).unwrap_or_default();
        let text = super::chars::ink_box(after, source.chars);
        let (at, text_at) = if rtl {
            (column.right - first.x1, column.right - text[2])
        } else {
            (first.x0 - column.left, text[0] - column.left)
        };
        marker = Some(Marker {
            text: mark.marker.chars().map(symbol).collect(),
            ordered: mark.ordered,
            at,
            text_at,
        });
    }
    for (i, (line, info)) in group.iter().enumerate() {
        if i > 0 {
            if breaks.get(i) == Some(&true) {
                runs.inline(Inline::LineBreak);
            } else {
                runs.join(info.text.chars().next());
            }
        }
        runs.line(line, if i == 0 { skip } else { 0 });
    }
    dropped.push_str(&runs.dropped);
    let spans: Vec<(f64, f64)> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let x0 = if i == 0
                && let Some(m) = &marker
            {
                column.left + m.text_at
            } else {
                l.x0
            };
            if rtl {
                (
                    column.left + column.right - l.x1,
                    column.left + column.right - x0,
                )
            } else {
                (x0, l.x1)
            }
        })
        .collect();
    let solo = first.solo && first.atoms.iter().any(|a| matches!(a, Atom::Tab { .. }));
    let shape = if let Some(x) = first.hang {
        Shape {
            indent: x - column.left,
            first_line: first.x0 - x,
            ..Shape::default()
        }
    } else if solo {
        Shape {
            indent: spans.first().map_or(0.0, |s| s.0 - column.left),
            ..Shape::default()
        }
    } else {
        shape(&spans, column, size)
    };
    let pitch = median(
        lines
            .windows(2)
            .filter_map(|w| Some(w.get(1)?.base - w.first()?.base))
            .collect(),
    )
    .unwrap_or(1.2 * size)
    .clamp(0.5 * size, 4.0 * size);
    let pictured = runs.content.iter().any(|c| matches!(c, Inline::Picture(_)));
    let clean = |v: f64| {
        if v.is_finite() {
            v.clamp(0.0, 1584.0)
        } else {
            0.0
        }
    };
    let p = Paragraph {
        align: shape.align,
        indent: clean(shape.indent),
        indent_end: clean(shape.indent_end),
        first_line: if shape.first_line.is_finite() {
            shape.first_line.clamp(-clean(shape.indent), 1584.0)
        } else {
            0.0
        },
        pitch: (!pictured).then_some(pitch),
        tabs: if let Some(x) = first.hang {
            vec![Tab {
                at: (x - column.left).clamp(0.0, 1584.0),
                kind: TabKind::Start,
                dots: false,
            }]
        } else if solo {
            tabs(first, source, column)
        } else {
            Vec::new()
        },
        rtl,
        shade: lines.iter().find_map(|l| l.shade),
        content: runs.content,
        ..Paragraph::default()
    };
    let reaches = if rtl {
        last.x0 <= last_info.edges.0 + 1.5 * size && last.x0 <= column.left + 3.0 * size
    } else {
        last.x1 >= column.right - 2.0 * size
    };
    Some(Para {
        p,
        top: first.base - 0.8 * pitch,
        bottom: last.base + 0.2 * pitch,
        size,
        lines: lines.len(),
        bold: group.iter().all(|g| g.1.bold),
        marker,
        open_end: reaches && !ended(&last_info.text),
        starts_lower: first_info
            .text
            .chars()
            .next()
            .is_some_and(char::is_lowercase),
    })
}

/// The paragraphs of the lines of a column, in order. `lists` takes list
/// markers off the text; `dropped` gathers the characters left out.
pub(super) fn paragraphs(
    lines: &[Line],
    source: Source,
    column: Column,
    lists: bool,
    dropped: &mut String,
) -> Vec<Para> {
    let infos = describe(lines, source, column, lists);
    let usual = usual_pitch(lines);
    let mut out = Vec::new();
    let mut group: Vec<(&Line, &Info)> = Vec::new();
    let mut breaks: Vec<bool> = Vec::new();
    for (line, info) in lines.iter().zip(&infos) {
        // A paragraph's length is bounded, and with it the work of each
        // decision about it.
        let next = if group.len() >= 200 {
            Next::New
        } else {
            next_line(&group, (line, info), source, column, usual)
        };
        if next == Next::New && !group.is_empty() {
            out.extend(build(&group, &breaks, source, column, dropped));
            group.clear();
            breaks.clear();
        }
        group.push((line, info));
        breaks.push(next == Next::Broken);
    }
    out.extend(build(&group, &breaks, source, column, dropped));
    out
}
