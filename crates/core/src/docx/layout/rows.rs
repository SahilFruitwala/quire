//! Lines on one baseline: pieces of one line put together, list markers
//! and dot leaders joined to their text, and the rows at the page's edges
//! that may be headers and footers (step 13).

use super::chars::{Atom, Ch, Line};

/// Whether `text` is a page number: digits, or a roman numeral.
pub(super) fn numeral(text: &str) -> bool {
    !text.is_empty()
        && (text.chars().all(|c| c.is_ascii_digit())
            || (text.len() <= 7 && text.chars().all(|c| "ivxlcIVXLC".contains(c))))
}

/// Whether the line is only a list marker.
fn marker(line: &Line, chars: &[Ch]) -> bool {
    let text = line.text(chars);
    text.chars().count() <= 5
        && crate::markdown::leading_marker(|i| {
            text.chars().chain([' ', 'x']).nth(i).map(|c| (c, c == ' '))
        })
        .is_some()
}

fn dot(a: &Atom, chars: &[Ch]) -> bool {
    matches!(a, Atom::Ch(i) if chars.get(*i).is_some_and(|c| matches!(c.c, '.' | '…')))
}

fn blank(a: &Atom, chars: &[Ch]) -> bool {
    match a {
        Atom::Space => true,
        Atom::Ch(i) => chars.get(*i).is_some_and(|c| c.space),
        _ => false,
    }
}

/// Take the trailing leader dots (four or more, spaced or not) off `atoms`.
fn take_dots(atoms: &mut Vec<Atom>, chars: &[Ch], dropped: &mut String) -> bool {
    let tail = atoms
        .iter()
        .rposition(|a| !dot(a, chars) && !blank(a, chars))
        .map_or(0, |i| i.saturating_add(1));
    let dots = atoms
        .get(tail..)
        .unwrap_or_default()
        .iter()
        .filter(|a| dot(a, chars))
        .count();
    if dots < 4 || tail == 0 {
        return false;
    }
    dropped.extend(atoms.drain(tail..).filter_map(|a| match a {
        Atom::Ch(i) => chars.get(i).filter(|c| !c.space).map(|c| c.c),
        _ => None,
    }));
    true
}

/// "Title ...... 12" in one line: the dots become a tab.
pub(super) fn leaders(line: &mut Line, chars: &[Ch], dropped: &mut String) {
    // Blanks after the number are no part of it.
    let end = line
        .atoms
        .iter()
        .rposition(|a| !blank(a, chars))
        .map_or(0, |i| i.saturating_add(1));
    let last = line
        .atoms
        .get(..end)
        .unwrap_or_default()
        .iter()
        .rposition(|a| dot(a, chars) || blank(a, chars));
    let Some(from) = last.map(|i| i.saturating_add(1)) else {
        return;
    };
    let number: String = line
        .atoms
        .get(from..end)
        .unwrap_or_default()
        .iter()
        .filter_map(|a| match a {
            Atom::Ch(i) => chars.get(*i).map(|c| c.c),
            _ => None,
        })
        .take(12)
        .collect();
    if !numeral(&number) {
        return;
    }
    let mut head = line.atoms.clone();
    let tail = head.split_off(from);
    if take_dots(&mut head, chars, dropped) {
        head.push(Atom::Tab { dots: true });
        head.extend(tail);
        line.atoms = head;
        line.solo = true;
    }
}

/// Put `next`, on the same baseline to the right, at the end of `line`, with
/// a space or a tab between.
pub(super) fn append(line: &mut Line, next: Line, tab: bool, chars: &[Ch], dropped: &mut String) {
    let numbered = numeral(&next.text(chars));
    let dots = numbered && take_dots(&mut line.atoms, chars, dropped);
    if dots || tab {
        line.atoms.push(Atom::Tab { dots });
        line.solo = true;
    } else {
        line.atoms.push(Atom::Space);
    }
    line.atoms.extend(next.atoms);
    line.x0 = line.x0.min(next.x0);
    line.x1 = line.x1.max(next.x1);
}

/// Whether two lines share a baseline.
#[allow(clippy::arithmetic_side_effects)] // f64 only
pub(super) fn level(a: &Line, b: &Line) -> bool {
    (a.base - b.base).abs() <= 0.35 * a.size.min(b.size)
}

/// Join the pieces of one line that are closer than `gap`, and list markers
/// with what they mark. Order is kept.
#[allow(clippy::arithmetic_side_effects)] // f64 only
pub(super) fn pieces(lines: Vec<Line>, chars: &[Ch], gap: f64, dropped: &mut String) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::with_capacity(lines.len());
    for line in lines {
        if let Some(last) = out.last_mut()
            && level(last, &line)
            && line.x0 >= last.x1 - 0.5 * line.size
        {
            let apart = line.x0 - last.x1;
            if apart < gap || (apart < 6.0 * line.size && marker(last, chars)) {
                append(last, line, false, chars, dropped);
                continue;
            }
        }
        out.push(line);
    }
    for line in &mut out {
        leaders(line, chars, dropped);
    }
    out
}

/// Lines sorted into rows by baseline, each row left to right.
pub(super) fn rows(mut lines: Vec<Line>) -> Vec<Vec<Line>> {
    lines.sort_by(|a, b| a.base.total_cmp(&b.base));
    let mut out: Vec<Vec<Line>> = Vec::new();
    for line in lines {
        match out.last_mut() {
            Some(row) if row.first().is_some_and(|f| level(f, &line)) => row.push(line),
            _ => out.push(vec![line]),
        }
    }
    for row in &mut out {
        row.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    }
    out
}

/// The pieces of a row as one line, with tabs between.
pub(super) fn tabbed(row: Vec<Line>, chars: &[Ch], dropped: &mut String) -> Option<Line> {
    let mut row = row.into_iter();
    let mut first = row.next()?;
    for next in row {
        append(&mut first, next, true, chars, dropped);
    }
    Some(first)
}

/// The rows at the top and bottom edges of a page that could be its header
/// and footer: at most three each, apart from the text by a line, and in the
/// outer 15% of the page. The rest of the lines are returned in their order.
#[allow(clippy::arithmetic_side_effects)] // f64 only
pub(super) fn edges(
    lines: Vec<Line>,
    chars: &[Ch],
    (width, height): (f64, f64),
    body: (f64, f64),
) -> (Vec<Line>, Vec<Vec<Line>>, Vec<Vec<Line>>) {
    let all = rows(lines);
    let spans: Vec<(f64, f64, f64)> = all
        .iter()
        .map(|r| {
            let base = r.first().map_or(0.0, |l| l.base);
            let size = r.iter().fold(0.0f64, |m, l| m.max(l.size));
            (base - 0.8 * size, base + 0.2 * size, size)
        })
        .collect();
    // A short row with a number, such as "Page 2 of 9", may stand closer
    // to the text: it is taken out only when it repeats. Not one whose text
    // goes on in the next row.
    let numbered = |i: usize, next: usize| {
        all.get(i).zip(all.get(next)).is_some_and(|(r, n)| {
            let long: f64 = r.iter().map(|l| l.x1 - l.x0).sum();
            long < 0.4 * width
                && r.iter()
                    .any(|l| l.text(chars).chars().any(|c| c.is_ascii_digit()))
                && !r.iter().any(|l| n.iter().any(|o| o.block == l.block))
        })
    };
    let apart = |above: usize, below: usize, edge: usize| match (spans.get(above), spans.get(below))
    {
        (Some(a), Some(b)) => {
            let other = if edge == above { below } else { above };
            let need = if numbered(edge, other) { 0.15 } else { 0.6 };
            b.0 - a.1 >= need * a.2.min(b.2)
        }
        _ => true,
    };
    let top = (1..=3.min(all.len()))
        .rev()
        .find(|&n| {
            let within = spans
                .get(n - 1)
                .is_some_and(|s| f64::midpoint(s.0, s.1) <= 0.15 * height);
            // Tables and pictures count as text too.
            let clear = spans.get(n - 1).is_some_and(|s| s.1 <= body.0);
            within && clear && apart(n - 1, n, n - 1)
        })
        .unwrap_or(0);
    let count = all.len();
    let bottom = (1..=3.min(count - top))
        .rev()
        .find(|&n| {
            let at = count - n;
            let within = spans
                .get(at)
                .is_some_and(|s| f64::midpoint(s.0, s.1) >= 0.85 * height);
            let clear = spans.get(at).is_some_and(|s| s.0 >= body.1);
            within && clear && (at == 0 || apart(at - 1, at, at))
        })
        .unwrap_or(0);
    let mut all = all.into_iter();
    let head: Vec<Vec<Line>> = all.by_ref().take(top).collect();
    let mut middle: Vec<Line> = all.by_ref().take(count - top - bottom).flatten().collect();
    let foot: Vec<Vec<Line>> = all.collect();
    middle.sort_by_key(|l| l.order);
    (middle, head, foot)
}

/// Give each dropped capital back to the line it starts, as ordinary text,
/// and take back the room it made the lines beside it keep.
#[allow(clippy::arithmetic_side_effects)] // f64 and in-range indices
pub(super) fn drop_caps(mut lines: Vec<Line>, chars: &mut [Ch]) -> Vec<Line> {
    // A page has a handful at most.
    let caps: Vec<usize> = (0..lines.len())
        .filter(|&i| {
            lines.get(i).is_some_and(|l| {
                let mut letters = l.chars(chars).filter(|c| !c.space);
                letters.next().is_some_and(|c| c.c.is_alphabetic()) && letters.count() <= 1
            })
        })
        .take(50)
        .collect();
    let mut gone = Vec::new();
    for i in caps {
        let Some(cap) = lines.get(i) else { continue };
        let (left, right, size) = (cap.x0, cap.x1, cap.size);
        let [_, top, _, bottom] = cap.bbox();
        let beside = |l: &Line| {
            1.8 * l.size <= size
                && l.x0 >= right - 2.0
                && l.x0 - right <= 2.0 * l.size
                && l.base > top
                && l.base < bottom + 0.5 * l.size
        };
        let first = (0..lines.len())
            .filter(|&k| {
                lines
                    .get(k)
                    .is_some_and(|l| beside(l) && (l.bbox()[1] - top).abs() <= l.size)
            })
            .min_by(|&a, &b| {
                let base = |k: usize| lines.get(k).map_or(0.0, |l| l.base);
                base(a).total_cmp(&base(b))
            });
        let Some(first) = first else { continue };
        let atoms: Vec<Atom> = lines.get(i).map(|l| l.atoms.clone()).unwrap_or_default();
        let (small, edge) = lines.get(first).map_or((size, left), |l| (l.size, l.x0));
        for atom in &atoms {
            if let Atom::Ch(c) = atom
                && let Some(c) = chars.get_mut(*c)
            {
                c.size = small;
            }
        }
        for line in lines.iter_mut().filter(|l| beside(l)) {
            line.x0 -= edge - left;
        }
        if let Some(line) = lines.get_mut(first) {
            line.atoms.splice(0..0, atoms);
        }
        gone.push(i);
    }
    let mut at = 0usize;
    lines.retain(|_| {
        let keep = !gone.contains(&at);
        at += 1;
        keep
    });
    lines
}
